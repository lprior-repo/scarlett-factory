use crate::pg::collection::{CollectionSchema, Column, ColumnDefault, ColumnType, Index, Partial};

const CREATED_AT: Column = Column {
    name: "createdAt",
    ty: ColumnType::TimestampNoTz,
    nullable: false,
    primary_key: false,
    default: None,
};
const UPDATED_AT: Column = Column {
    name: "updatedAt",
    ty: ColumnType::TimestampNoTz,
    nullable: false,
    primary_key: false,
    default: None,
};
const CREATED_AT_Z: Column = Column {
    name: "createdAtZ",
    ty: ColumnType::Timestamp,
    nullable: true,
    primary_key: false,
    default: Some(ColumnDefault::Literal("now()")),
};
const UPDATED_AT_Z: Column = Column {
    name: "updatedAtZ",
    ty: ColumnType::Timestamp,
    nullable: true,
    primary_key: false,
    default: Some(ColumnDefault::Literal("now()")),
};

static MCP_CLIENTS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("status", ColumnType::Text),
    Column::new("activeVersionId", ColumnType::Text).nullable(),
    Column::new("authorId", ColumnType::Text).nullable(),
    Column::new("organizationId", ColumnType::Text).nullable(),
    Column::new("projectId", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_MCP_CLIENTS: CollectionSchema = CollectionSchema {
    name: "scarlett_mcp_clients",
    columns: MCP_CLIENTS,
    unique_indexes: &[],
    indexes: &[],
};

static MCP_CLIENT_VERSIONS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("mcpClientId", ColumnType::Text),
    Column::new("versionNumber", ColumnType::Integer),
    Column::new("name", ColumnType::Text),
    Column::new("description", ColumnType::Text).nullable(),
    Column::new("servers", ColumnType::Json),
    Column::new("changedFields", ColumnType::Json).nullable(),
    Column::new("changeMessage", ColumnType::Text).nullable(),
    CREATED_AT,
    CREATED_AT_Z,
];

pub static SCARLETT_MCP_CLIENT_VERSIONS: CollectionSchema = CollectionSchema {
    name: "scarlett_mcp_client_versions",
    columns: MCP_CLIENT_VERSIONS,
    unique_indexes: &[Index {
        name: "idx_mcp_client_versions_client_version",
        columns: &["mcpClientId", "versionNumber"],
        partial: Partial::All,
    }],
    indexes: &[],
};

static MCP_SERVERS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("status", ColumnType::Text),
    Column::new("activeVersionId", ColumnType::Text).nullable(),
    Column::new("authorId", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_MCP_SERVERS: CollectionSchema = CollectionSchema {
    name: "scarlett_mcp_servers",
    columns: MCP_SERVERS,
    unique_indexes: &[],
    indexes: &[],
};

static MCP_SERVER_VERSIONS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("mcpServerId", ColumnType::Text),
    Column::new("versionNumber", ColumnType::Integer),
    Column::new("name", ColumnType::Text),
    Column::new("version", ColumnType::Text),
    Column::new("description", ColumnType::Text).nullable(),
    Column::new("instructions", ColumnType::Text).nullable(),
    Column::new("repository", ColumnType::Json).nullable(),
    Column::new("releaseDate", ColumnType::Text).nullable(),
    Column::new("isLatest", ColumnType::Boolean).nullable(),
    Column::new("packageCanonical", ColumnType::Text).nullable(),
    Column::new("tools", ColumnType::Json).nullable(),
    Column::new("agents", ColumnType::Json).nullable(),
    Column::new("workflows", ColumnType::Json).nullable(),
    Column::new("changedFields", ColumnType::Json).nullable(),
    Column::new("changeMessage", ColumnType::Text).nullable(),
    CREATED_AT,
    CREATED_AT_Z,
];

pub static SCARLETT_MCP_SERVER_VERSIONS: CollectionSchema = CollectionSchema {
    name: "scarlett_mcp_server_versions",
    columns: MCP_SERVER_VERSIONS,
    unique_indexes: &[Index {
        name: "idx_mcp_server_versions_server_version",
        columns: &["mcpServerId", "versionNumber"],
        partial: Partial::All,
    }],
    indexes: &[],
};

static WORKSPACES: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("status", ColumnType::Text),
    Column::new("activeVersionId", ColumnType::Text).nullable(),
    Column::new("authorId", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_WORKSPACES: CollectionSchema = CollectionSchema {
    name: "scarlett_workspaces",
    columns: WORKSPACES,
    unique_indexes: &[],
    indexes: &[],
};

static WORKSPACE_VERSIONS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("workspaceId", ColumnType::Text),
    Column::new("versionNumber", ColumnType::Integer),
    Column::new("name", ColumnType::Text),
    Column::new("description", ColumnType::Text).nullable(),
    Column::new("filesystem", ColumnType::Json).nullable(),
    Column::new("sandbox", ColumnType::Json).nullable(),
    Column::new("mounts", ColumnType::Json).nullable(),
    Column::new("search", ColumnType::Json).nullable(),
    Column::new("skills", ColumnType::Json).nullable(),
    Column::new("tools", ColumnType::Json).nullable(),
    Column::new("autoSync", ColumnType::Boolean).nullable(),
    Column::new("operationTimeout", ColumnType::Numeric).nullable(),
    Column::new("changedFields", ColumnType::Json).nullable(),
    Column::new("changeMessage", ColumnType::Text).nullable(),
    CREATED_AT,
    CREATED_AT_Z,
];

pub static SCARLETT_WORKSPACE_VERSIONS: CollectionSchema = CollectionSchema {
    name: "scarlett_workspace_versions",
    columns: WORKSPACE_VERSIONS,
    unique_indexes: &[Index {
        name: "idx_workspace_versions_workspace_version",
        columns: &["workspaceId", "versionNumber"],
        partial: Partial::All,
    }],
    indexes: &[],
};

static FAVORITES: &[Column] = &[
    Column::new("userId", ColumnType::Text).primary_key(),
    Column::new("entityType", ColumnType::Text).primary_key(),
    Column::new("entityId", ColumnType::Text).primary_key(),
    CREATED_AT,
    CREATED_AT_Z,
];

pub static SCARLETT_FAVORITES: CollectionSchema = CollectionSchema {
    name: "scarlett_favorites",
    columns: FAVORITES,
    unique_indexes: &[],
    indexes: &[Index {
        name: "idx_favorites_entity",
        columns: &["entityType", "entityId"],
        partial: Partial::All,
    }],
};

static AGENT_VERSIONS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("agentId", ColumnType::Text),
    Column::new("versionNumber", ColumnType::Integer),
    Column::new("name", ColumnType::Text),
    Column::new("description", ColumnType::Text).nullable(),
    Column::new("instructions", ColumnType::Text),
    Column::new("model", ColumnType::Json),
    Column::new("modelList", ColumnType::Json).nullable(),
    Column::new("tools", ColumnType::Json).nullable(),
    Column::new("defaultOptions", ColumnType::Json).nullable(),
    Column::new("workflows", ColumnType::Json).nullable(),
    Column::new("agents", ColumnType::Json).nullable(),
    Column::new("integrationTools", ColumnType::Json).nullable(),
    Column::new("toolProviders", ColumnType::Json).nullable(),
    Column::new("inputProcessors", ColumnType::Json).nullable(),
    Column::new("outputProcessors", ColumnType::Json).nullable(),
    Column::new("memory", ColumnType::Json).nullable(),
    Column::new("scorers", ColumnType::Json).nullable(),
    Column::new("mcpClients", ColumnType::Json).nullable(),
    Column::new("requestContextSchema", ColumnType::Json).nullable(),
    Column::new("workspace", ColumnType::Json).nullable(),
    Column::new("skills", ColumnType::Json).nullable(),
    Column::new("skillsFormat", ColumnType::Text).nullable(),
    Column::new("durable", ColumnType::Json).nullable(),
    Column::new("browser", ColumnType::Json).nullable(),
    Column::new("changedFields", ColumnType::Json).nullable(),
    Column::new("changeMessage", ColumnType::Text).nullable(),
    CREATED_AT,
    CREATED_AT_Z,
];

pub static SCARLETT_AGENT_VERSIONS: CollectionSchema = CollectionSchema {
    name: "scarlett_agent_versions",
    columns: AGENT_VERSIONS,
    unique_indexes: &[],
    indexes: &[],
};

static AGENTS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("status", ColumnType::Text),
    Column::new("activeVersionId", ColumnType::Text).nullable(),
    Column::new("authorId", ColumnType::Text).nullable(),
    Column::new("visibility", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    Column::new("favoriteCount", ColumnType::Integer).nullable(),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_AGENTS: CollectionSchema = CollectionSchema {
    name: "scarlett_agents",
    columns: AGENTS,
    unique_indexes: &[],
    indexes: &[],
};

static WORKFLOW_DEFINITIONS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("description", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    Column::new("inputSchema", ColumnType::Json),
    Column::new("outputSchema", ColumnType::Json),
    Column::new("stateSchema", ColumnType::Json).nullable(),
    Column::new("requestContextSchema", ColumnType::Json).nullable(),
    Column::new("graph", ColumnType::Json),
    Column::new("schedule", ColumnType::Json).nullable(),
    Column::new("status", ColumnType::Text),
    Column::new("source", ColumnType::Text),
    Column::new("authorId", ColumnType::Text).nullable(),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_WORKFLOW_DEFINITIONS: CollectionSchema = CollectionSchema {
    name: "scarlett_workflow_definitions",
    columns: WORKFLOW_DEFINITIONS,
    unique_indexes: &[],
    indexes: &[Index {
        name: "idx_workflow_definitions_status",
        columns: &["status"],
        partial: Partial::All,
    }],
};

static PROMPT_BLOCKS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("status", ColumnType::Text),
    Column::new("activeVersionId", ColumnType::Text).nullable(),
    Column::new("authorId", ColumnType::Text).nullable(),
    Column::new("organizationId", ColumnType::Text).nullable(),
    Column::new("projectId", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_PROMPT_BLOCKS: CollectionSchema = CollectionSchema {
    name: "scarlett_prompt_blocks",
    columns: PROMPT_BLOCKS,
    unique_indexes: &[],
    indexes: &[],
};

static PROMPT_BLOCK_VERSIONS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("blockId", ColumnType::Text),
    Column::new("versionNumber", ColumnType::Integer),
    Column::new("name", ColumnType::Text),
    Column::new("description", ColumnType::Text).nullable(),
    Column::new("content", ColumnType::Text),
    Column::new("rules", ColumnType::Json).nullable(),
    Column::new("requestContextSchema", ColumnType::Json).nullable(),
    Column::new("changedFields", ColumnType::Json).nullable(),
    Column::new("changeMessage", ColumnType::Text).nullable(),
    CREATED_AT,
    CREATED_AT_Z,
];

pub static SCARLETT_PROMPT_BLOCK_VERSIONS: CollectionSchema = CollectionSchema {
    name: "scarlett_prompt_block_versions",
    columns: PROMPT_BLOCK_VERSIONS,
    unique_indexes: &[Index {
        name: "idx_prompt_block_versions_block_version",
        columns: &["blockId", "versionNumber"],
        partial: Partial::All,
    }],
    indexes: &[],
};

static SKILLS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("status", ColumnType::Text),
    Column::new("activeVersionId", ColumnType::Text).nullable(),
    Column::new("authorId", ColumnType::Text).nullable(),
    Column::new("visibility", ColumnType::Text).nullable(),
    Column::new("favoriteCount", ColumnType::Integer).nullable(),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_SKILLS: CollectionSchema = CollectionSchema {
    name: "scarlett_skills",
    columns: SKILLS,
    unique_indexes: &[],
    indexes: &[],
};

static SKILL_VERSIONS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("skillId", ColumnType::Text),
    Column::new("versionNumber", ColumnType::Integer),
    Column::new("name", ColumnType::Text),
    Column::new("description", ColumnType::Text),
    Column::new("instructions", ColumnType::Text),
    Column::new("license", ColumnType::Text).nullable(),
    Column::new("compatibility", ColumnType::Json).nullable(),
    Column::new("source", ColumnType::Json).nullable(),
    Column::new("references", ColumnType::Json).nullable(),
    Column::new("scripts", ColumnType::Json).nullable(),
    Column::new("assets", ColumnType::Json).nullable(),
    Column::new("files", ColumnType::Json).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    Column::new("tree", ColumnType::Json).nullable(),
    Column::new("changedFields", ColumnType::Json).nullable(),
    Column::new("changeMessage", ColumnType::Text).nullable(),
    CREATED_AT,
    CREATED_AT_Z,
];

pub static SCARLETT_SKILL_VERSIONS: CollectionSchema = CollectionSchema {
    name: "scarlett_skill_versions",
    columns: SKILL_VERSIONS,
    unique_indexes: &[Index {
        name: "idx_skill_versions_skill_version",
        columns: &["skillId", "versionNumber"],
        partial: Partial::All,
    }],
    indexes: &[],
};

static SKILL_BLOBS: &[Column] = &[
    Column::new("hash", ColumnType::Text).primary_key(),
    Column::new("content", ColumnType::Text),
    Column::new("size", ColumnType::Integer),
    Column::new("mimeType", ColumnType::Text).nullable(),
    CREATED_AT,
    CREATED_AT_Z,
];

pub static SCARLETT_SKILL_BLOBS: CollectionSchema = CollectionSchema {
    name: "scarlett_skill_blobs",
    columns: SKILL_BLOBS,
    unique_indexes: &[],
    indexes: &[],
};

static DATASETS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("name", ColumnType::Text),
    Column::new("description", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    Column::new("inputSchema", ColumnType::Json).nullable(),
    Column::new("groundTruthSchema", ColumnType::Json).nullable(),
    Column::new("requestContextSchema", ColumnType::Json).nullable(),
    Column::new("tags", ColumnType::Json).nullable(),
    Column::new("targetType", ColumnType::Text).nullable(),
    Column::new("targetIds", ColumnType::Json).nullable(),
    Column::new("scorerIds", ColumnType::Json).nullable(),
    Column::new("organizationId", ColumnType::Text).nullable(),
    Column::new("projectId", ColumnType::Text).nullable(),
    Column::new("candidateKey", ColumnType::Text).nullable(),
    Column::new("candidateId", ColumnType::Text).nullable(),
    Column::new("version", ColumnType::Integer),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_DATASETS: CollectionSchema = CollectionSchema {
    name: "scarlett_datasets",
    columns: DATASETS,
    unique_indexes: &[],
    indexes: &[
        Index {
            name: "idx_datasets_org_project",
            columns: &["organizationId", "projectId"],
            partial: Partial::All,
        },
        Index {
            name: "idx_datasets_candidate",
            columns: &["candidateKey", "candidateId"],
            partial: Partial::All,
        },
    ],
};

static DATASET_ITEMS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("datasetVersion", ColumnType::Integer).primary_key(),
    Column::new("datasetId", ColumnType::Text),
    Column::new("externalId", ColumnType::Text).nullable(),
    Column::new("organizationId", ColumnType::Text).nullable(),
    Column::new("projectId", ColumnType::Text).nullable(),
    Column::new("validTo", ColumnType::Integer).nullable(),
    Column::new("isDeleted", ColumnType::Boolean),
    Column::new("input", ColumnType::Json),
    Column::new("groundTruth", ColumnType::Json).nullable(),
    Column::new("requestContext", ColumnType::Json).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    Column::new("source", ColumnType::Json).nullable(),
    Column::new("expectedTrajectory", ColumnType::Json).nullable(),
    Column::new("toolMocks", ColumnType::Json).nullable(),
    Column::new("unmockedToolPolicy", ColumnType::Text).nullable(),
    Column::new("scorerIds", ColumnType::Json).nullable(),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_DATASET_ITEMS: CollectionSchema = CollectionSchema {
    name: "scarlett_dataset_items",
    columns: DATASET_ITEMS,
    unique_indexes: &[],
    indexes: &[
        Index {
            name: "idx_dataset_items_dataset_validto",
            columns: &["datasetId", "validTo"],
            partial: Partial::All,
        },
        Index {
            name: "idx_dataset_items_dataset_version",
            columns: &["datasetId", "datasetVersion"],
            partial: Partial::All,
        },
        Index {
            name: "idx_dataset_items_external_id_history",
            columns: &["datasetId", "externalId", "datasetVersion"],
            partial: Partial::All,
        },
        Index {
            name: "idx_dataset_items_dataset_validto_deleted",
            columns: &["datasetId", "validTo", "isDeleted"],
            partial: Partial::All,
        },
        Index {
            name: "idx_dataset_items_org_project",
            columns: &["organizationId", "projectId"],
            partial: Partial::All,
        },
    ],
};

static DATASET_VERSIONS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("datasetId", ColumnType::Text),
    Column::new("version", ColumnType::Integer),
    CREATED_AT,
    CREATED_AT_Z,
];

pub static SCARLETT_DATASET_VERSIONS: CollectionSchema = CollectionSchema {
    name: "scarlett_dataset_versions",
    columns: DATASET_VERSIONS,
    unique_indexes: &[Index {
        name: "idx_dataset_versions_dataset_version_unique",
        columns: &["datasetId", "version"],
        partial: Partial::All,
    }],
    indexes: &[Index {
        name: "idx_dataset_versions_dataset_version",
        columns: &["datasetId", "version"],
        partial: Partial::All,
    }],
};

static EXPERIMENTS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("name", ColumnType::Text).nullable(),
    Column::new("description", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    Column::new("provenance", ColumnType::Json).nullable(),
    Column::new("runnerAttestation", ColumnType::Json).nullable(),
    Column::new("experimentSetId", ColumnType::Text).nullable(),
    Column::new("comparisonId", ColumnType::Text).nullable(),
    Column::new("variantId", ColumnType::Text).nullable(),
    Column::new("trialIndex", ColumnType::Integer).nullable(),
    Column::new("datasetId", ColumnType::Text).nullable(),
    Column::new("datasetVersion", ColumnType::Integer).nullable(),
    Column::new("targetType", ColumnType::Text).nullable(),
    Column::new("targetId", ColumnType::Text).nullable(),
    Column::new("scorerIds", ColumnType::Json).nullable(),
    Column::new("scorerVersions", ColumnType::Json).nullable(),
    Column::new("status", ColumnType::Text),
    Column::new("totalItems", ColumnType::Integer),
    Column::new("succeededCount", ColumnType::Integer),
    Column::new("failedCount", ColumnType::Integer),
    Column::new("skippedCount", ColumnType::Integer),
    Column::new("startedAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("completedAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("agentVersion", ColumnType::Text).nullable(),
    Column::new("organizationId", ColumnType::Text).nullable(),
    Column::new("projectId", ColumnType::Text).nullable(),
    CREATED_AT,
    UPDATED_AT,
    Column {
        name: "startedAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "completedAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_EXPERIMENTS: CollectionSchema = CollectionSchema {
    name: "scarlett_experiments",
    columns: EXPERIMENTS,
    unique_indexes: &[],
    indexes: &[
        Index {
            name: "idx_experiments_datasetid",
            columns: &["datasetId"],
            partial: Partial::All,
        },
        Index {
            name: "idx_experiments_grouping",
            columns: &["experimentSetId", "comparisonId", "variantId", "trialIndex"],
            partial: Partial::All,
        },
        Index {
            name: "idx_experiments_org_project",
            columns: &["organizationId", "projectId"],
            partial: Partial::All,
        },
    ],
};

static EXPERIMENT_RESULTS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("experimentId", ColumnType::Text),
    Column::new("itemId", ColumnType::Text),
    Column::new("itemDatasetVersion", ColumnType::Integer).nullable(),
    Column::new("input", ColumnType::Json),
    Column::new("output", ColumnType::Json).nullable(),
    Column::new("groundTruth", ColumnType::Json).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    Column::new("error", ColumnType::Json).nullable(),
    Column::new("startedAt", ColumnType::TimestampNoTz),
    Column::new("completedAt", ColumnType::TimestampNoTz),
    Column::new("retryCount", ColumnType::Integer),
    Column::new("attempt", ColumnType::Integer).nullable(),
    Column::new("traceId", ColumnType::Text).nullable(),
    Column::new("status", ColumnType::Text).nullable(),
    Column::new("tags", ColumnType::Json).nullable(),
    Column::new("comment", ColumnType::Text).nullable(),
    Column::new("toolMockReport", ColumnType::Json).nullable(),
    Column::new("organizationId", ColumnType::Text).nullable(),
    Column::new("projectId", ColumnType::Text).nullable(),
    CREATED_AT,
    Column {
        name: "startedAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "completedAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    CREATED_AT_Z,
];

pub static SCARLETT_EXPERIMENT_RESULTS: CollectionSchema = CollectionSchema {
    name: "scarlett_experiment_results",
    columns: EXPERIMENT_RESULTS,
    unique_indexes: &[Index {
        name: "idx_experiment_results_exp_item_attempt",
        columns: &["experimentId", "itemId", "attempt"],
        partial: Partial::All,
    }],
    indexes: &[
        Index {
            name: "idx_experiment_results_experimentid",
            columns: &["experimentId"],
            partial: Partial::All,
        },
        Index {
            name: "idx_experiment_results_org_project",
            columns: &["organizationId", "projectId"],
            partial: Partial::All,
        },
    ],
};

static THREADS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("resourceId", ColumnType::Text),
    Column::new("title", ColumnType::Text),
    Column::new("metadata", ColumnType::Json).nullable(),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
    Column::new("org_id", ColumnType::Text).nullable(),
    Column::new("project_id", ColumnType::Uuid).nullable(),
];

pub static SCARLETT_THREADS: CollectionSchema = CollectionSchema {
    name: "scarlett_threads",
    columns: THREADS,
    unique_indexes: &[],
    indexes: &[
        Index {
            name: "scarlett_threads_resourceid_createdat_idx",
            columns: &["resourceId", "createdAt"],
            partial: Partial::All,
        },
        Index {
            name: "scarlett_threads_metadata_gin_idx",
            columns: &["metadata"],
            partial: Partial::All,
        },
        Index {
            name: "scarlett_threads_org_project_idx",
            columns: &["org_id", "project_id"],
            partial: Partial::All,
        },
    ],
};

static MESSAGES: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("thread_id", ColumnType::Text),
    Column::new("content", ColumnType::Text),
    Column::new("role", ColumnType::Text),
    Column::new("type", ColumnType::Text),
    CREATED_AT,
    Column::new("resourceId", ColumnType::Text).nullable(),
    CREATED_AT_Z,
    Column::new("org_id", ColumnType::Text).nullable(),
    Column::new("project_id", ColumnType::Uuid).nullable(),
];

pub static SCARLETT_MESSAGES: CollectionSchema = CollectionSchema {
    name: "scarlett_messages",
    columns: MESSAGES,
    unique_indexes: &[],
    indexes: &[
        Index {
            name: "scarlett_messages_thread_id_createdat_idx",
            columns: &["thread_id", "createdAt"],
            partial: Partial::All,
        },
        Index {
            name: "scarlett_messages_org_project_idx",
            columns: &["org_id", "project_id"],
            partial: Partial::All,
        },
    ],
};

static RESOURCES: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("workingMemory", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
    Column::new("org_id", ColumnType::Text).nullable(),
    Column::new("project_id", ColumnType::Uuid).nullable(),
];

pub static SCARLETT_RESOURCES: CollectionSchema = CollectionSchema {
    name: "scarlett_resources",
    columns: RESOURCES,
    unique_indexes: &[],
    indexes: &[Index {
        name: "scarlett_resources_org_project_idx",
        columns: &["org_id", "project_id"],
        partial: Partial::All,
    }],
};

static OBS_MEM: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("lookupKey", ColumnType::Text),
    Column::new("scope", ColumnType::Text),
    Column::new("resourceId", ColumnType::Text).nullable(),
    Column::new("threadId", ColumnType::Text).nullable(),
    Column::new("activeObservations", ColumnType::Text),
    Column::new("activeObservationsPendingUpdate", ColumnType::Text).nullable(),
    Column::new("originType", ColumnType::Text),
    Column::new("config", ColumnType::Text),
    Column::new("generationCount", ColumnType::Integer),
    Column::new("supersededBy", ColumnType::Text).nullable(),
    Column::new("lastObservedAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("lastReflectionAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("pendingMessageTokens", ColumnType::Integer),
    Column::new("totalTokensObserved", ColumnType::Integer),
    Column::new("observationTokenCount", ColumnType::Integer),
    Column::new("isObserving", ColumnType::Boolean),
    Column::new("isReflecting", ColumnType::Boolean),
    Column::new("observedMessageIds", ColumnType::Json).nullable(),
    Column::new("observedTimezone", ColumnType::Text).nullable(),
    Column::new("bufferedObservations", ColumnType::Text).nullable(),
    Column::new("bufferedObservationTokens", ColumnType::Integer).nullable(),
    Column::new("bufferedMessageIds", ColumnType::Json).nullable(),
    Column::new("bufferedReflection", ColumnType::Text).nullable(),
    Column::new("bufferedReflectionTokens", ColumnType::Integer).nullable(),
    Column::new("bufferedReflectionInputTokens", ColumnType::Integer).nullable(),
    Column::new("reflectedObservationLineCount", ColumnType::Integer).nullable(),
    Column::new("bufferedObservationChunks", ColumnType::Json).nullable(),
    Column::new("isBufferingObservation", ColumnType::Boolean),
    Column::new("isBufferingReflection", ColumnType::Boolean),
    Column::new("lastBufferedAtTokens", ColumnType::Integer),
    Column::new("lastBufferedAtTime", ColumnType::TimestampNoTz).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    CREATED_AT,
    UPDATED_AT,
    Column {
        name: "lastObservedAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "lastReflectionAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "lastBufferedAtTimeZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    CREATED_AT_Z,
    UPDATED_AT_Z,
    Column::new("org_id", ColumnType::Text).nullable(),
    Column::new("project_id", ColumnType::Uuid).nullable(),
];

pub static SCARLETT_OBSERVATIONAL_MEMORY: CollectionSchema = CollectionSchema {
    name: "scarlett_observational_memory",
    columns: OBS_MEM,
    unique_indexes: &[],
    indexes: &[
        Index {
            name: "idx_om_lookup_key",
            columns: &["lookupKey"],
            partial: Partial::All,
        },
        Index {
            name: "scarlett_observational_memory_org_project_idx",
            columns: &["org_id", "project_id"],
            partial: Partial::All,
        },
    ],
};

static MEM_RUN_FENCES: &[Column] = &[
    Column::new("runId", ColumnType::Text).primary_key(),
    Column::new("generation", ColumnType::Bigint),
    Column::new("ownerId", ColumnType::Text),
    Column::new("retiredAt", ColumnType::Bigint).nullable(),
];

pub static SCARLETT_MEMORY_RUN_FENCES: CollectionSchema = CollectionSchema {
    name: "scarlett_memory_run_fences",
    columns: MEM_RUN_FENCES,
    unique_indexes: &[],
    indexes: &[],
};

static BG_TASKS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("tool_call_id", ColumnType::Text),
    Column::new("tool_name", ColumnType::Text),
    Column::new("agent_id", ColumnType::Text),
    Column::new("run_id", ColumnType::Text),
    Column::new("thread_id", ColumnType::Text).nullable(),
    Column::new("resource_id", ColumnType::Text).nullable(),
    Column::new("status", ColumnType::Text),
    Column::new("args", ColumnType::Json),
    Column::new("result", ColumnType::Json).nullable(),
    Column::new("error", ColumnType::Json).nullable(),
    Column::new("suspend_payload", ColumnType::Json).nullable(),
    Column::new("retry_count", ColumnType::Integer),
    Column::new("max_retries", ColumnType::Integer),
    Column::new("timeout_ms", ColumnType::Integer),
    CREATED_AT,
    Column::new("startedAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("suspendedAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("completedAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("ownerId", ColumnType::Text).nullable(),
    Column::new("leaseExpiresAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("expiresAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    CREATED_AT_Z,
    Column {
        name: "startedAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "suspendedAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "completedAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "leaseExpiresAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "expiresAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
];

pub static SCARLETT_BACKGROUND_TASKS: CollectionSchema = CollectionSchema {
    name: "scarlett_background_tasks",
    columns: BG_TASKS,
    unique_indexes: &[],
    indexes: &[
        Index {
            name: "scarlett_bg_tasks_status_created_at_idx",
            columns: &["status", "createdAt"],
            partial: Partial::All,
        },
        Index {
            name: "scarlett_bg_tasks_agent_status_idx",
            columns: &["agent_id", "status"],
            partial: Partial::All,
        },
        Index {
            name: "scarlett_bg_tasks_thread_idx",
            columns: &["thread_id", "createdAt"],
            partial: Partial::All,
        },
        Index {
            name: "scarlett_bg_tasks_tool_call_idx",
            columns: &["tool_call_id"],
            partial: Partial::All,
        },
    ],
};

static SCHEDULES: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("target", ColumnType::Json),
    Column::new("cron", ColumnType::Text),
    Column::new("timezone", ColumnType::Text).nullable(),
    Column::new("status", ColumnType::Text),
    Column::new("next_fire_at", ColumnType::Bigint),
    Column::new("last_fire_at", ColumnType::Bigint).nullable(),
    Column::new("last_run_id", ColumnType::Text).nullable(),
    Column::new("created_at", ColumnType::Bigint),
    Column::new("updated_at", ColumnType::Bigint),
    Column::new("metadata", ColumnType::Json).nullable(),
    Column::new("owner_type", ColumnType::Text).nullable(),
    Column::new("owner_id", ColumnType::Text).nullable(),
    Column::new("run_at", ColumnType::Bigint).nullable(),
    Column::new("end_at", ColumnType::Bigint).nullable(),
];

pub static SCARLETT_SCHEDULES: CollectionSchema = CollectionSchema {
    name: "scarlett_schedules",
    columns: SCHEDULES,
    unique_indexes: &[],
    indexes: &[Index {
        name: "idx_scarlett_schedules_status_next_fire",
        columns: &["status", "next_fire_at"],
        partial: Partial::All,
    }],
};

static SCHEDULE_TRIGGERS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("schedule_id", ColumnType::Text),
    Column::new("run_id", ColumnType::Text).nullable(),
    Column::new("scheduled_fire_at", ColumnType::Bigint),
    Column::new("actual_fire_at", ColumnType::Bigint),
    Column::new("outcome", ColumnType::Text),
    Column::new("error", ColumnType::Text).nullable(),
    Column::new("trigger_kind", ColumnType::Text),
    Column::new("parent_trigger_id", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
];

pub static SCARLETT_SCHEDULE_TRIGGERS: CollectionSchema = CollectionSchema {
    name: "scarlett_schedule_triggers",
    columns: SCHEDULE_TRIGGERS,
    unique_indexes: &[],
    indexes: &[Index {
        name: "idx_scarlett_schedule_triggers_schedule_fire",
        columns: &["schedule_id", "actual_fire_at"],
        partial: Partial::All,
    }],
};

static SCORER_DEF_VERSIONS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("scorerDefinitionId", ColumnType::Text),
    Column::new("versionNumber", ColumnType::Integer),
    Column::new("name", ColumnType::Text),
    Column::new("description", ColumnType::Text).nullable(),
    Column::new("type", ColumnType::Text),
    Column::new("model", ColumnType::Json).nullable(),
    Column::new("instructions", ColumnType::Text).nullable(),
    Column::new("scoreRange", ColumnType::Json).nullable(),
    Column::new("presetConfig", ColumnType::Json).nullable(),
    Column::new("defaultSampling", ColumnType::Json).nullable(),
    Column::new("changedFields", ColumnType::Json).nullable(),
    Column::new("changeMessage", ColumnType::Text).nullable(),
    CREATED_AT,
    CREATED_AT_Z,
];

pub static SCARLETT_SCORER_DEFINITION_VERSIONS: CollectionSchema = CollectionSchema {
    name: "scarlett_scorer_definition_versions",
    columns: SCORER_DEF_VERSIONS,
    unique_indexes: &[Index {
        name: "idx_scorer_definition_versions_def_version",
        columns: &["scorerDefinitionId", "versionNumber"],
        partial: Partial::All,
    }],
    indexes: &[],
};

static SCORER_DEFINITIONS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("status", ColumnType::Text),
    Column::new("activeVersionId", ColumnType::Text).nullable(),
    Column::new("authorId", ColumnType::Text).nullable(),
    Column::new("organizationId", ColumnType::Text).nullable(),
    Column::new("projectId", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_SCORER_DEFINITIONS: CollectionSchema = CollectionSchema {
    name: "scarlett_scorer_definitions",
    columns: SCORER_DEFINITIONS,
    unique_indexes: &[],
    indexes: &[],
};

static SCORERS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("scorerId", ColumnType::Text),
    Column::new("traceId", ColumnType::Text).nullable(),
    Column::new("spanId", ColumnType::Text).nullable(),
    Column::new("runId", ColumnType::Text),
    Column::new("scorer", ColumnType::Json),
    Column::new("preprocessStepResult", ColumnType::Json).nullable(),
    Column::new("extractStepResult", ColumnType::Json).nullable(),
    Column::new("analyzeStepResult", ColumnType::Json).nullable(),
    Column::new("score", ColumnType::Double),
    Column::new("reason", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    Column::new("preprocessPrompt", ColumnType::Text).nullable(),
    Column::new("extractPrompt", ColumnType::Text).nullable(),
    Column::new("generateScorePrompt", ColumnType::Text).nullable(),
    Column::new("generateReasonPrompt", ColumnType::Text).nullable(),
    Column::new("analyzePrompt", ColumnType::Text).nullable(),
    Column::new("reasonPrompt", ColumnType::Text).nullable(),
    Column::new("input", ColumnType::Json),
    Column::new("output", ColumnType::Json),
    Column::new("additionalContext", ColumnType::Json).nullable(),
    Column::new("requestContext", ColumnType::Json).nullable(),
    Column::new("entityType", ColumnType::Text).nullable(),
    Column::new("entity", ColumnType::Json).nullable(),
    Column::new("entityId", ColumnType::Text).nullable(),
    Column::new("source", ColumnType::Text),
    Column::new("resourceId", ColumnType::Text).nullable(),
    Column::new("threadId", ColumnType::Text).nullable(),
    Column::new("organizationId", ColumnType::Text).nullable(),
    Column::new("userId", ColumnType::Text).nullable(),
    Column::new("projectId", ColumnType::Text).nullable(),
    Column::new("batchId", ColumnType::Text).nullable(),
    Column::new("datasetId", ColumnType::Text).nullable(),
    Column::new("datasetItemId", ColumnType::Text).nullable(),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_SCORERS: CollectionSchema = CollectionSchema {
    name: "scarlett_scorers",
    columns: SCORERS,
    unique_indexes: &[],
    indexes: &[Index {
        name: "scarlett_scores_trace_id_span_id_created_at_idx",
        columns: &["traceId", "spanId", "createdAt"],
        partial: Partial::All,
    }],
};

static THREAD_STATE: &[Column] = &[
    Column::new("threadId", ColumnType::Text).primary_key(),
    Column::new("type", ColumnType::Text).primary_key(),
    Column::new("value", ColumnType::Json),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
    Column::new("org_id", ColumnType::Text).nullable(),
    Column::new("project_id", ColumnType::Uuid).nullable(),
];

pub static SCARLETT_THREAD_STATE: CollectionSchema = CollectionSchema {
    name: "scarlett_thread_state",
    columns: THREAD_STATE,
    unique_indexes: &[],
    indexes: &[Index {
        name: "scarlett_thread_state_org_project_idx",
        columns: &["org_id", "project_id"],
        partial: Partial::All,
    }],
};

static TOOL_PROVIDER_CONNECTIONS: &[Column] = &[
    Column::new("authorId", ColumnType::Text).primary_key(),
    Column::new("providerId", ColumnType::Text).primary_key(),
    Column::new("connectionId", ColumnType::Text).primary_key(),
    Column::new("toolkit", ColumnType::Text),
    Column::new("label", ColumnType::Text).nullable(),
    Column::new("scope", ColumnType::Text),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_TOOL_PROVIDER_CONNECTIONS: CollectionSchema = CollectionSchema {
    name: "scarlett_tool_provider_connections",
    columns: TOOL_PROVIDER_CONNECTIONS,
    unique_indexes: &[],
    indexes: &[Index {
        name: "idx_tool_provider_connections_author",
        columns: &["authorId", "providerId", "toolkit"],
        partial: Partial::All,
    }],
};

static WORKFLOW_RUN_ENTRIES: &[Column] = &[
    Column::new("workflow_name", ColumnType::Text).primary_key(),
    Column::new("run_id", ColumnType::Text).primary_key(),
    Column::new("seq", ColumnType::Integer).primary_key(),
    Column::new("kind", ColumnType::Text),
    Column::new("step_id", ColumnType::Text).nullable(),
    Column::new("payload", ColumnType::Json).nullable(),
    Column::new("first_seq", ColumnType::Integer).nullable(),
];

pub static SCARLETT_WORKFLOW_RUN_ENTRIES: CollectionSchema = CollectionSchema {
    name: "scarlett_workflow_run_entries",
    columns: WORKFLOW_RUN_ENTRIES,
    unique_indexes: &[],
    indexes: &[Index {
        name: "scarlett_workflow_run_entries_step_idx",
        columns: &["workflow_name", "run_id", "kind", "step_id", "seq"],
        partial: Partial::All,
    }],
};

static WORKFLOW_RUN_OWNERS: &[Column] = &[
    Column::new("runId", ColumnType::Text).primary_key(),
    Column::new("generation", ColumnType::Bigint),
    Column::new("ownerId", ColumnType::Text),
    Column::new("leaseExpiresAt", ColumnType::Bigint).nullable(),
    Column::new("updatedAt", ColumnType::Bigint),
];

pub static SCARLETT_WORKFLOW_RUN_OWNERS: CollectionSchema = CollectionSchema {
    name: "scarlett_workflow_run_owners",
    columns: WORKFLOW_RUN_OWNERS,
    unique_indexes: &[],
    indexes: &[],
};

static WORKFLOW_RUNS: &[Column] = &[
    Column::new("workflow_name", ColumnType::Text).primary_key(),
    Column::new("run_id", ColumnType::Text).primary_key(),
    Column::new("resourceId", ColumnType::Text).nullable(),
    Column::new("threadId", ColumnType::Text).nullable(),
    Column::new("status", ColumnType::Text),
    Column::new("header", ColumnType::Json),
    Column::new("lastSeq", ColumnType::Integer),
    Column::new("startStateSeq", ColumnType::Integer),
    Column::new("stateShared", ColumnType::Boolean),
    Column::new("stateSeq", ColumnType::Integer),
    Column::new("statePatchCount", ColumnType::Integer),
    Column::new("statePatchBytes", ColumnType::Integer),
    Column::new("stateBytes", ColumnType::Integer).nullable(),
    Column::new("runToken", ColumnType::Text),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_WORKFLOW_RUNS: CollectionSchema = CollectionSchema {
    name: "scarlett_workflow_runs",
    columns: WORKFLOW_RUNS,
    unique_indexes: &[],
    indexes: &[
        Index {
            name: "scarlett_workflow_runs_name_createdat_idx",
            columns: &["workflow_name", "createdAt"],
            partial: Partial::All,
        },
        Index {
            name: "scarlett_workflow_runs_name_status_createdat_idx",
            columns: &["workflow_name", "status", "createdAt"],
            partial: Partial::All,
        },
        Index {
            name: "scarlett_workflow_runs_threadid_idx",
            columns: &["threadId"],
            partial: Partial::All,
        },
    ],
};

static WORKFLOW_SNAPSHOT: &[Column] = &[
    Column::new("workflow_name", ColumnType::Text).primary_key(),
    Column::new("run_id", ColumnType::Text).primary_key(),
    Column::new("resourceId", ColumnType::Text).nullable(),
    Column::new("snapshot", ColumnType::Json),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_WORKFLOW_SNAPSHOT: CollectionSchema = CollectionSchema {
    name: "scarlett_workflow_snapshot",
    columns: WORKFLOW_SNAPSHOT,
    unique_indexes: &[],
    indexes: &[
        Index {
            name: "scarlett_workflow_snapshot_name_createdat_idx",
            columns: &["workflow_name", "createdAt"],
            partial: Partial::All,
        },
        Index {
            name: "scarlett_workflow_snapshot_name_status_createdat_idx",
            columns: &["workflow_name", "snapshot"],
            partial: Partial::All,
        },
        Index {
            name: "scarlett_workflow_snapshot_threadid_idx",
            columns: &["snapshot"],
            partial: Partial::All,
        },
    ],
};

static CHANNEL_CONFIG: &[Column] = &[
    Column::new("platform", ColumnType::Text).primary_key(),
    Column::new("data", ColumnType::Json),
    UPDATED_AT,
    UPDATED_AT_Z,
];

pub static SCARLETT_CHANNEL_CONFIG: CollectionSchema = CollectionSchema {
    name: "scarlett_channel_config",
    columns: CHANNEL_CONFIG,
    unique_indexes: &[],
    indexes: &[],
};

static CHANNEL_INSTALLATIONS: &[Column] = &[
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("platform", ColumnType::Text),
    Column::new("agentId", ColumnType::Text),
    Column::new("status", ColumnType::Text),
    Column::new("webhookId", ColumnType::Text).nullable(),
    Column::new("data", ColumnType::Json),
    Column::new("configHash", ColumnType::Text).nullable(),
    Column::new("error", ColumnType::Text).nullable(),
    CREATED_AT,
    UPDATED_AT,
    CREATED_AT_Z,
    UPDATED_AT_Z,
];

pub static SCARLETT_CHANNEL_INSTALLATIONS: CollectionSchema = CollectionSchema {
    name: "scarlett_channel_installations",
    columns: CHANNEL_INSTALLATIONS,
    unique_indexes: &[Index {
        name: "idx_channel_installations_webhook",
        columns: &["webhookId"],
        partial: Partial::WhereNotNull("webhookId"),
    }],
    indexes: &[Index {
        name: "idx_channel_installations_platform_agent",
        columns: &["platform", "agentId"],
        partial: Partial::All,
    }],
};

static NOTIFICATIONS: &[Column] = &[
    Column::new("threadId", ColumnType::Text).primary_key(),
    Column::new("id", ColumnType::Text).primary_key(),
    Column::new("source", ColumnType::Text),
    Column::new("kind", ColumnType::Text),
    Column::new("priority", ColumnType::Text),
    Column::new("status", ColumnType::Text),
    Column::new("summary", ColumnType::Text),
    Column::new("payload", ColumnType::Json).nullable(),
    Column::new("resourceId", ColumnType::Text).nullable(),
    Column::new("agentId", ColumnType::Text).nullable(),
    Column::new("sourceId", ColumnType::Text).nullable(),
    Column::new("dedupeKey", ColumnType::Text).nullable(),
    Column::new("coalesceKey", ColumnType::Text).nullable(),
    Column::new("coalescedCount", ColumnType::Integer),
    Column::new("attributes", ColumnType::Json).nullable(),
    CREATED_AT,
    UPDATED_AT,
    Column::new("deliveredAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("seenAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("dismissedAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("archivedAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("discardedAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("deliverAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("summaryAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("deliveryReason", ColumnType::Text).nullable(),
    Column::new("deliveryAttempts", ColumnType::Integer),
    Column::new("lastDeliveryAttemptAt", ColumnType::TimestampNoTz).nullable(),
    Column::new("lastDeliveryError", ColumnType::Text).nullable(),
    Column::new("deliveredSignalId", ColumnType::Text).nullable(),
    Column::new("summarySignalId", ColumnType::Text).nullable(),
    Column::new("metadata", ColumnType::Json).nullable(),
    CREATED_AT_Z,
    UPDATED_AT_Z,
    Column {
        name: "deliveredAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "seenAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "dismissedAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "archivedAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "discardedAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "deliverAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "summaryAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
    Column {
        name: "lastDeliveryAttemptAtZ",
        ty: ColumnType::Timestamp,
        nullable: true,
        primary_key: false,
        default: Some(ColumnDefault::Literal("now()")),
    },
];

pub static SCARLETT_NOTIFICATIONS: CollectionSchema = CollectionSchema {
    name: "scarlett_notifications",
    columns: NOTIFICATIONS,
    unique_indexes: &[],
    indexes: &[
        Index {
            name: "idx_notifications_coalescing",
            columns: &[
                "threadId",
                "source",
                "kind",
                "status",
                "agentId",
                "resourceId",
                "dedupeKey",
                "coalesceKey",
            ],
            partial: Partial::All,
        },
        Index {
            name: "idx_notifications_due",
            columns: &["status", "deliverAt", "summaryAt"],
            partial: Partial::All,
        },
        Index {
            name: "idx_notifications_thread_status_updated",
            columns: &["threadId", "status", "updatedAt"],
            partial: Partial::All,
        },
    ],
};

pub fn all_scarlett_schemas() -> Box<[CollectionSchema]> {
    Box::new([
        SCARLETT_MCP_CLIENTS,
        SCARLETT_MCP_CLIENT_VERSIONS,
        SCARLETT_MCP_SERVERS,
        SCARLETT_MCP_SERVER_VERSIONS,
        SCARLETT_WORKSPACES,
        SCARLETT_WORKSPACE_VERSIONS,
        SCARLETT_FAVORITES,
        SCARLETT_AGENT_VERSIONS,
        SCARLETT_AGENTS,
        SCARLETT_WORKFLOW_DEFINITIONS,
        SCARLETT_PROMPT_BLOCKS,
        SCARLETT_PROMPT_BLOCK_VERSIONS,
        SCARLETT_SKILLS,
        SCARLETT_SKILL_VERSIONS,
        SCARLETT_SKILL_BLOBS,
        SCARLETT_DATASETS,
        SCARLETT_DATASET_ITEMS,
        SCARLETT_DATASET_VERSIONS,
        SCARLETT_EXPERIMENTS,
        SCARLETT_EXPERIMENT_RESULTS,
        SCARLETT_THREADS,
        SCARLETT_MESSAGES,
        SCARLETT_RESOURCES,
        SCARLETT_OBSERVATIONAL_MEMORY,
        SCARLETT_MEMORY_RUN_FENCES,
        SCARLETT_BACKGROUND_TASKS,
        SCARLETT_SCHEDULES,
        SCARLETT_SCHEDULE_TRIGGERS,
        SCARLETT_SCORER_DEFINITION_VERSIONS,
        SCARLETT_SCORER_DEFINITIONS,
        SCARLETT_SCORERS,
        SCARLETT_THREAD_STATE,
        SCARLETT_TOOL_PROVIDER_CONNECTIONS,
        SCARLETT_WORKFLOW_RUN_ENTRIES,
        SCARLETT_WORKFLOW_RUN_OWNERS,
        SCARLETT_WORKFLOW_RUNS,
        SCARLETT_WORKFLOW_SNAPSHOT,
        SCARLETT_CHANNEL_CONFIG,
        SCARLETT_CHANNEL_INSTALLATIONS,
        SCARLETT_NOTIFICATIONS,
    ])
}
