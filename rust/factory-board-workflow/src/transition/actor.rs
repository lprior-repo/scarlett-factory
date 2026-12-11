#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionActor {
    Human { id: String },
    System { id: String },
    Agent { binding_id: String, role: String },
    Github { login: String },
    Gitlab { username: String },
}

impl TransitionActor {
    pub fn id(&self) -> String {
        match self {
            Self::Human { id } | Self::System { id } => id.clone(),
            Self::Agent { binding_id, .. } => format!("agent:{binding_id}"),
            Self::Github { login } => format!("github:{login}"),
            Self::Gitlab { username } => format!("gitlab:{username}"),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Human { .. } => "human",
            Self::System { .. } => "system",
            Self::Agent { .. } => "agent",
            Self::Github { .. } => "github",
            Self::Gitlab { .. } => "gitlab",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditActor {
    pub actor_id: String,
    pub actor_type: &'static str,
}

pub fn is_agent_actor(id: &str) -> bool {
    id.starts_with("agent:") || id == "factory-tool-result-rule"
}

pub fn is_factory_principal_id(id: &str) -> bool {
    id.starts_with("factory-project:")
}

pub fn audit_actor_of(actor: &TransitionActor) -> AuditActor {
    let actor_id = actor.id();
    let actor_type = match actor {
        TransitionActor::Github { .. } | TransitionActor::Gitlab { .. } => "human",
        TransitionActor::Human { .. } if is_agent_actor(&actor_id) => "agent",
        TransitionActor::Human { .. } if is_factory_principal_id(&actor_id) => "system",
        TransitionActor::Human { .. } => "human",
        other => other.kind(),
    };
    AuditActor {
        actor_id,
        actor_type,
    }
}
