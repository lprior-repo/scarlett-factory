use std::collections::BTreeMap;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};

use super::{
    memory::{Memory, ModelRef, number_value},
    rules::RuleGroup,
    schema::{self, Variable},
    section::Section,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct EntityConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<RuleGroup>,
}

pub(crate) type Entities = BTreeMap<String, EntityConfig>;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ScorerConfig {
    pub entity: EntityConfig,
    pub rate: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Strategy {
    Latest,
    Live,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct SkillConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<Strategy>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BlockBody {
    Text(String),
    Shared(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Block {
    pub key: u64,
    pub body: BlockBody,
    pub rules: Option<RuleGroup>,
}

impl Block {
    fn is_filled(&self) -> bool {
        let (BlockBody::Text(text) | BlockBody::Shared(text)) = &self.body;
        !text.trim().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct McpClient {
    pub key: u64,
    pub id: Option<String>,
    pub name: String,
    pub description: String,
    pub servers: Value,
    pub selected: BTreeMap<String, Value>,
}

impl McpClient {
    pub(crate) fn server_count(&self) -> usize {
        self.servers.as_object().map_or(0, Map::len)
    }

    pub(super) fn create_body(&self) -> Value {
        let mut body = json!({"name": self.name, "servers": self.servers});
        if !self.description.is_empty() {
            if let Some(object) = body.as_object_mut() {
                object.insert("description".to_owned(), json!(self.description));
            }
        }
        body
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Draft {
    pub name: String,
    pub description: String,
    pub model: ModelRef,
    pub model_list: Option<Value>,
    pub blocks: Vec<Block>,
    pub tools: Entities,
    pub integration_tools: Entities,
    pub workflows: Entities,
    pub agents: Entities,
    pub scorers: BTreeMap<String, ScorerConfig>,
    pub skills: BTreeMap<String, SkillConfig>,
    pub workspace: Option<Value>,
    pub memory: Memory,
    pub memory_ref: Option<String>,
    pub schema: Option<Value>,
    pub variables: Vec<Variable>,
    pub mcp_clients: Vec<McpClient>,
    pub mcp_to_delete: Vec<String>,
    next_key: Counter,
}

#[derive(Clone, Debug, Default)]
struct Counter(u64);

impl PartialEq for Counter {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            model: ModelRef::default(),
            model_list: None,
            blocks: vec![Block {
                key: 0,
                body: BlockBody::Text(String::new()),
                rules: None,
            }],
            tools: Entities::new(),
            integration_tools: Entities::new(),
            workflows: Entities::new(),
            agents: Entities::new(),
            scorers: BTreeMap::new(),
            skills: BTreeMap::new(),
            workspace: None,
            memory: Memory::default(),
            memory_ref: None,
            schema: Some(json!({})),
            variables: Vec::new(),
            mcp_clients: Vec::new(),
            mcp_to_delete: Vec::new(),
            next_key: Counter::default(),
        }
    }
}

static NULL: Value = Value::Null;

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    match value.get(key) {
        Some(value) => value,
        None => &NULL,
    }
}

fn text(value: &Value) -> String {
    match value.as_str() {
        Some(text) => text.to_owned(),
        None => String::new(),
    }
}

fn serialize_or<T: Serialize>(value: &T, fallback: Value) -> Value {
    match serde_json::to_value(value) {
        Ok(value) => value,
        Err(_) => fallback,
    }
}

fn merged<T: DeserializeOwned>(raw: &Value, what: &str) -> Result<BTreeMap<String, T>, String> {
    let read = |value: &Value| {
        T::deserialize(value)
            .map_err(|error| format!("This agent's {what} could not be read: {error}"))
    };
    let mut found = BTreeMap::new();
    let mut take = |record: &Value| -> Result<(), String> {
        for (id, config) in record.as_object().into_iter().flatten() {
            found.insert(id.clone(), read(config)?);
        }
        Ok(())
    };
    match raw {
        Value::Array(entries) => {
            for entry in entries {
                match entry.as_str() {
                    Some(id) => take(&json!({ id: {} }))?,
                    None => take(field(entry, "value"))?,
                }
            }
        }
        record => take(record)?,
    }
    Ok(found)
}

fn system_text(raw: &Value) -> String {
    match raw {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(system_text)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        raw => text(field(raw, "content")),
    }
}

fn read_model_list(raw: &Value) -> Option<Value> {
    let entries = raw.as_array()?;
    Some(
        entries
            .iter()
            .filter_map(|entry| {
                let nested = field(entry, "model");
                let provider = field(nested, "provider")
                    .as_str()
                    .or(field(entry, "provider").as_str())?;
                let model = field(nested, "modelId")
                    .as_str()
                    .or(field(entry, "modelId").as_str())?;
                Some(json!({
                    "id": field(entry, "id").as_str()?,
                    "provider": provider,
                    "modelId": model,
                    "enabled": field(entry, "enabled") != &json!(false),
                    "maxRetries": field(entry, "maxRetries").as_f64().map_or(json!(0), number_value),
                }))
            })
            .collect(),
    )
}

fn record<T: Serialize>(entries: &BTreeMap<String, T>) -> Value {
    serialize_or(entries, json!({}))
}

fn nested_tools(tools: &Entities) -> Value {
    let mut providers = Map::new();
    for (id, config) in tools {
        if let Some((provider, slug)) = id.split_once(':') {
            let entry = providers
                .entry(provider)
                .or_insert_with(|| json!({"tools": {}}));
            if let Some(tools) = entry.get_mut("tools").and_then(Value::as_object_mut) {
                tools.insert(slug.to_owned(), serialize_or(config, json!({})));
            }
        }
    }
    Value::Object(providers)
}

fn read_scorers(raw: &Value) -> Result<BTreeMap<String, ScorerConfig>, String> {
    let mut scorers = BTreeMap::new();
    for (id, config) in merged::<Value>(raw, "scorers")? {
        let sampling = field(&config, "sampling");
        let rate = match field(sampling, "rate").as_f64() {
            Some(rate) => rate,
            None => 0.0,
        };
        let scorer = ScorerConfig {
            rate: (field(sampling, "type").as_str() == Some("ratio")).then_some(rate),
            entity: serde_json::from_value(config)
                .map_err(|error| format!("This agent's scorers could not be read: {error}"))?,
        };
        scorers.insert(id, scorer);
    }
    Ok(scorers)
}

fn read_integration_tools(raw: &Value) -> Result<Entities, String> {
    let mut tools = Entities::new();
    for (provider, config) in raw.as_object().into_iter().flatten() {
        for (slug, config) in merged(field(config, "tools"), "integration tools")? {
            tools.insert(format!("{provider}:{slug}"), config);
        }
    }
    Ok(tools)
}

fn read_mcp_clients(draft: &mut Draft, raw: &Value) {
    for (id, config) in raw.as_object().into_iter().flatten() {
        let key = draft.fresh_key();
        draft.mcp_clients.push(McpClient {
            key,
            id: Some(id.clone()),
            name: id.clone(),
            description: String::new(),
            servers: json!({}),
            selected: match field(config, "tools").as_object() {
                Some(tools) => tools.clone(),
                None => Map::new(),
            }
            .into_iter()
            .collect(),
        });
    }
}

impl Draft {
    pub(crate) fn from_agent(raw: &Value) -> Result<Self, String> {
        let mut draft = Self {
            name: text(field(raw, "name")),
            description: text(field(raw, "description")),
            model: ModelRef {
                provider: text(field(field(raw, "model"), "provider")),
                name: text(field(field(raw, "model"), "name")),
            },
            model_list: read_model_list(field(raw, "modelList")),
            blocks: Vec::new(),
            tools: merged(field(raw, "tools"), "tools")?,
            workflows: merged(field(raw, "workflows"), "workflows")?,
            agents: merged(field(raw, "agents"), "sub-agents")?,
            skills: merged(field(raw, "skills"), "skills")?,
            workspace: match field(raw, "workspace") {
                Value::Array(variants) => variants
                    .first()
                    .map(|variant| field(variant, "value").clone()),
                Value::Null => None,
                workspace => Some(workspace.clone()),
            },
            memory: Memory::read(field(raw, "memory")),
            memory_ref: (field(field(raw, "memory"), "type").as_str() == Some("id"))
                .then(|| {
                    field(field(raw, "memory"), "memoryId")
                        .as_str()
                        .map(str::to_owned)
                })
                .flatten(),
            schema: Some(field(raw, "requestContextSchema"))
                .filter(|schema| schema.is_object())
                .cloned(),
            ..Self::default()
        };
        draft.scorers = read_scorers(field(raw, "scorers"))?;
        draft.integration_tools = read_integration_tools(field(raw, "integrationTools"))?;
        if let Some(schema) = &draft.schema {
            draft.variables = schema::read_fields(schema, &mut draft.next_key.0);
        }
        draft.read_blocks(field(raw, "instructions"))?;
        read_mcp_clients(&mut draft, field(raw, "mcpClients"));
        Ok(draft)
    }

    fn read_blocks(&mut self, raw: &Value) -> Result<(), String> {
        let blocks = raw.as_array().filter(|blocks| {
            blocks
                .first()
                .is_some_and(|block| field(block, "type").is_string())
        });
        let Some(blocks) = blocks else {
            self.add_block(BlockBody::Text(system_text(raw)), None);
            return Ok(());
        };
        for block in blocks {
            let rules =
                match field(block, "rules") {
                    Value::Null => None,
                    rules => Some(RuleGroup::deserialize(rules).map_err(|error| {
                        format!("A display condition could not be read: {error}")
                    })?),
                };
            let body = match field(block, "type").as_str() {
                Some("prompt_block") => BlockBody::Text(system_text(field(block, "content"))),
                Some("prompt_block_ref") => BlockBody::Shared(text(field(block, "id"))),
                Some("text") => BlockBody::Text(text(field(block, "content"))),
                _ => continue,
            };
            self.add_block(body, rules);
        }
        Ok(())
    }

    pub(crate) fn fresh_key(&mut self) -> u64 {
        self.next_key.0 += 1;
        self.next_key.0
    }

    pub(crate) fn add_block(&mut self, body: BlockBody, rules: Option<RuleGroup>) -> u64 {
        let key = self.fresh_key();
        self.blocks.push(Block { key, body, rules });
        key
    }

    pub(crate) fn block_mut(&mut self, key: u64) -> Option<&mut Block> {
        self.blocks.iter_mut().find(|block| block.key == key)
    }

    pub(crate) fn move_block(&mut self, key: u64, to: usize) {
        if let Some(from) = self.blocks.iter().position(|block| block.key == key) {
            let block = self.blocks.remove(from);
            self.blocks.insert(to.min(self.blocks.len()), block);
        }
    }

    pub(crate) fn sync_schema(&mut self) {
        let edited = schema::object_schema(&self.variables);
        let mut kept = match self.schema.take() {
            Some(Value::Object(fields)) => fields,
            _ => Map::new(),
        };
        kept.remove("required");
        if let Value::Object(edited) = edited {
            kept.extend(edited);
        }
        self.schema = Some(Value::Object(kept));
    }

    pub(crate) fn has_variables(&self) -> bool {
        self.schema
            .as_ref()
            .and_then(|schema| field(schema, "properties").as_object())
            .is_some_and(|properties| !properties.is_empty())
    }

    pub(crate) fn has_instructions(&self) -> bool {
        self.blocks.iter().any(Block::is_filled)
    }

    pub(crate) fn prompt_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for block in &self.blocks {
            if let BlockBody::Shared(id) = &block.body {
                let id = id.trim();
                if !id.is_empty() && !ids.iter().any(|seen| seen == id) {
                    ids.push(id.to_owned());
                }
            }
        }
        ids
    }

    fn instructions(&self) -> Value {
        self.blocks
            .iter()
            .map(|block| {
                let mut sent = match &block.body {
                    BlockBody::Text(content) => json!({"type": "prompt_block", "content": content}),
                    BlockBody::Shared(id) => json!({"type": "prompt_block_ref", "id": id}),
                };
                if let Some(rules) = &block.rules {
                    if let Some(object) = sent.as_object_mut() {
                        object.insert("rules".to_owned(), serialize_or(rules, Value::Null));
                    }
                }
                sent
            })
            .collect()
    }

    fn scorers_body(&self) -> Value {
        self.scorers
            .iter()
            .map(|(id, scorer)| {
                let mut config = serialize_or(&scorer.entity, json!({}));
                if let Some(rate) = scorer.rate {
                    if let Some(object) = config.as_object_mut() {
                        object.insert(
                            "sampling".to_owned(),
                            json!({
                                "type": "ratio",
                                "rate": if rate.is_finite() { number_value(rate) } else { json!(0) }
                            }),
                        );
                    }
                }
                (id.clone(), config)
            })
            .collect::<Map<_, _>>()
            .into()
    }

    fn shared_body(&self) -> Map<String, Value> {
        let from_mcp = |name: &str| {
            self.mcp_clients
                .iter()
                .any(|client| client.selected.contains_key(name))
        };
        let tools: BTreeMap<&String, &EntityConfig> = self
            .tools
            .iter()
            .filter(|(name, _)| !from_mcp(name))
            .collect();
        let mcp_clients: Map<String, Value> = self
            .mcp_clients
            .iter()
            .filter_map(|client| {
                Some((
                    client.id.clone()?,
                    json!({"tools": record(&client.selected)}),
                ))
            })
            .collect();
        let filled = |entries: &Entities| (!entries.is_empty()).then(|| record(entries));
        let optional = [
            (
                "description",
                (!self.description.is_empty()).then(|| json!(self.description)),
            ),
            ("modelList", self.model_list.clone()),
            ("workflows", filled(&self.workflows)),
            ("agents", filled(&self.agents)),
            ("workspace", self.workspace.clone()),
            ("requestContextSchema", self.schema.clone()),
        ];
        let required = [
            ("name", json!(self.name)),
            ("instructions", self.instructions()),
            (
                "model",
                json!({"provider": self.model.provider, "name": self.model.name}),
            ),
            ("tools", serialize_or(&tools, json!({}))),
            ("integrationTools", nested_tools(&self.integration_tools)),
            ("mcpClients", Value::Object(mcp_clients)),
            ("scorers", self.scorers_body()),
            ("skills", record(&self.skills)),
        ];
        required
            .into_iter()
            .chain(
                optional
                    .into_iter()
                    .filter_map(|(key, value)| Some((key, value?))),
            )
            .map(|(key, value)| (key.to_owned(), value))
            .collect()
    }

    pub(crate) fn create_body(&self) -> Value {
        let mut body = self.shared_body();
        body.insert("autoPublish".into(), Value::Bool(false));
        if let Some(memory) = self.memory.write(true) {
            body.insert("memory".into(), memory);
        }
        Value::Object(body)
    }

    pub(crate) fn save_body(&self, before: &Self) -> Value {
        let mut body = self.shared_body();
        body.insert("autoPublish".into(), Value::Bool(false));
        let memory = match &self.memory_ref {
            Some(id) => Some(json!({"type": "id", "memoryId": id})),
            None => self.memory.write(false),
        };
        let had_memory = before.memory_ref.is_some() || before.memory.enabled;
        if let Some(memory) = memory.or_else(|| had_memory.then_some(Value::Null)) {
            body.insert("memory".into(), memory);
        }
        let cleared = [
            (
                "description",
                !before.description.is_empty() && self.description.is_empty(),
                json!(""),
            ),
            (
                "workflows",
                !before.workflows.is_empty() && self.workflows.is_empty(),
                json!({}),
            ),
            (
                "agents",
                !before.agents.is_empty() && self.agents.is_empty(),
                json!({}),
            ),
        ];
        for (key, cleared, empty) in cleared {
            if cleared {
                body.insert(key.into(), empty);
            }
        }
        Value::Object(body)
    }

    fn field_problems(&self) -> Vec<(Section, &'static str, String)> {
        let mut found = Vec::new();
        let mut report = |section, field, message: &str| {
            found.push((section, field, message.to_owned()));
        };
        if self.name.trim().is_empty() {
            report(Section::Information, "name", "Name is required");
        } else if self.name.chars().count() > 100 {
            report(
                Section::Information,
                "name",
                "Name must be 100 characters or less",
            );
        }
        if self.description.chars().count() > 500 {
            report(
                Section::Information,
                "description",
                "Description must be 500 characters or less",
            );
        }
        if self.model.provider.trim().is_empty() {
            report(Section::Information, "provider", "Provider is required");
        }
        if self.model.name.trim().is_empty() {
            report(Section::Information, "model", "Model is required");
        }
        if !self.has_instructions() {
            report(
                Section::Instructions,
                "instructions",
                "Instructions are required",
            );
        }
        found
    }

    fn entity_problems(&self) -> Vec<(Section, &'static str, String)> {
        let too_long = |config: &EntityConfig| {
            config
                .description
                .as_ref()
                .is_some_and(|text| text.chars().count() > 500)
        };
        let sections = [
            (Section::Tools, self.tools.iter()),
            (Section::Tools, self.integration_tools.iter()),
            (Section::Agents, self.agents.iter()),
            (Section::Workflows, self.workflows.iter()),
        ];
        let mut found = Vec::new();
        for (section, mut entries) in sections {
            if let Some((id, _)) = entries.find(|(_, config)| too_long(config)) {
                found.push((
                    section,
                    "entity",
                    format!("The description of {id} must be 500 characters or less"),
                ));
            }
        }
        found
    }

    pub(crate) fn problems(&self) -> Vec<(Section, &'static str, String)> {
        let mut found = self.field_problems();
        found.extend(self.entity_problems());
        let mut report = |section, field, message: &str| {
            found.push((section, field, message.to_owned()));
        };
        if self
            .mcp_clients
            .iter()
            .any(|client| client.name.trim().is_empty())
        {
            report(Section::Tools, "mcp", "MCP client name is required");
        }
        for (id, scorer) in &self.scorers {
            if scorer
                .entity
                .description
                .as_ref()
                .is_some_and(|text| text.chars().count() > 500)
            {
                report(
                    Section::Scorers,
                    "entity",
                    &format!("The description of {id} must be 500 characters or less"),
                );
            }
            if scorer.rate.is_some_and(|rate| !(0.0..=1.0).contains(&rate)) {
                report(
                    Section::Scorers,
                    "rate",
                    &format!("Sample Rate for {id} must be between 0 and 1"),
                );
            }
        }
        if let Some(problem) = self.memory.problem() {
            report(Section::Memory, "memory", &problem);
        }
        if let Some(problem) = schema::problem(&self.variables) {
            report(Section::Variables, "variables", &problem);
        }
        found
    }
}
