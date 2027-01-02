use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

use super::knowledge::KnowledgeError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum KnowledgeRole {
    Viewer,
    Contributor,
    Editor,
    Owner,
}

impl KnowledgeRole {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "viewer" => Some(Self::Viewer),
            "contributor" => Some(Self::Contributor),
            "editor" => Some(Self::Editor),
            "owner" => Some(Self::Owner),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Contributor => "contributor",
            Self::Editor => "editor",
            Self::Owner => "owner",
        }
    }

    pub fn at_least(self, minimum: Self) -> bool {
        self >= minimum
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Param(String),
    Literal(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopePattern {
    pub key: String,
    pub kind: String,
    pub segments: Vec<Segment>,
    pub params: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleReach {
    SelfScope,
    Exact,
    Prefix,
    BelongsTo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRule {
    pub principal: Option<ScopePattern>,
    pub role: KnowledgeRole,
    pub reach: RuleReach,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessDenial {
    pub principal: ScopePattern,
    pub bound: Vec<String>,
    pub parent_bound: Vec<String>,
    pub declared_on: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExclusiveGroup {
    pub id: String,
    pub params: Vec<String>,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemTypeAccess {
    pub inherit_access: bool,
    pub rules: Vec<AccessRule>,
}

#[derive(Debug, Clone)]
pub struct Declaration {
    pub key: String,
    pub pattern: ScopePattern,
    pub mint_run_identity: bool,
    pub rules: Vec<AccessRule>,
    pub denials: Vec<AccessDenial>,
    pub exclusive: Vec<ExclusiveGroup>,
    pub belongs_to: Option<ScopePattern>,
    pub child: Option<(String, String)>,
    pub children: Vec<String>,
    pub item_type_access: BTreeMap<String, ItemTypeAccess>,
}

#[derive(Debug, Clone)]
pub struct ConcreteDeclaration {
    pub rules: Vec<AccessRule>,
    pub denials: Vec<AccessDenial>,
    pub item_type_access: BTreeMap<String, ItemTypeAccess>,
}

#[derive(Debug, Clone)]
pub struct ScopeMatch {
    pub declaration: String,
    pub params: BTreeMap<String, String>,
    pub concrete_rules: Vec<AccessRule>,
    pub concrete_denials: Vec<AccessDenial>,
}

#[derive(Debug, Clone)]
pub struct CompiledScopes {
    pub declarations: BTreeMap<String, Declaration>,
    pub concrete: BTreeMap<String, ConcreteDeclaration>,
    by_type: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedDenial {
    pub principal: String,
    pub rule: String,
    pub declared_on: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessGrant {
    pub principal: String,
    pub role: KnowledgeRole,
    pub rule: String,
    pub via: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentAddress<'a> {
    Unknown,
    None,
    Address(&'a str),
}

impl<'a> ParentAddress<'a> {
    pub fn as_option(self) -> Option<&'a str> {
        match self {
            Self::Address(address) => Some(address),
            Self::Unknown | Self::None => None,
        }
    }
}

impl<'a> From<Option<&'a str>> for ParentAddress<'a> {
    fn from(value: Option<&'a str>) -> Self {
        match value {
            Some(address) => Self::Address(address),
            None => Self::Unknown,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParentParams {
    Unknown,
    Missing,
    Null,
    Bound(BTreeMap<String, String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeDenial {
    pub principal: String,
    pub declared_on: String,
}

#[derive(Debug, Clone, Default)]
pub struct HeldReach {
    pub addresses: BTreeSet<String>,
    pub prefixes: BTreeMap<String, ReachPrefix>,
    pub parents: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReachPrefix {
    pub declaration: String,
    pub prefix: String,
    pub params: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnowledgeReadScope {
    pub addresses: Vec<String>,
    pub prefixes: Vec<ReachPrefix>,
    pub children: Vec<ReachChild>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReachChild {
    pub declaration: String,
    pub parent_id: String,
}

#[derive(Debug, Clone)]
pub struct RuleSource<'a> {
    pub declaration: &'a Declaration,
    pub rules: &'a [AccessRule],
    pub address: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExclusiveConflict {
    pub message: String,
    pub group: Vec<String>,
    pub addresses: Vec<String>,
}

pub struct KnowledgeRunIdentity<'a> {
    pub run_scopes: &'a [String],
    pub agent_id: Option<&'a str>,
    pub resource_id: Option<&'a str>,
    pub thread_id: Option<&'a str>,
    pub persona_role: Option<&'a str>,
    pub persona_team_id: Option<&'a str>,
}

fn error(message: impl Into<String>) -> KnowledgeError {
    KnowledgeError(message.into())
}

fn valid_type(kind: &str) -> bool {
    let mut chars = kind.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|character| {
        character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_' || character == '-'
    })
}

fn valid_param(param: &str) -> bool {
    let Some(rest) = param.strip_prefix('$') else {
        return false;
    };
    let mut chars = rest.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn valid_child_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() || first.is_ascii_digit() => {}
        _ => return false,
    }
    chars.all(|character| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || character == '-'
            || character == '_'
    })
}

pub fn encode_scope_value(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '%' => encoded.push_str("%25"),
            '/' => encoded.push_str("%2F"),
            '#' => encoded.push_str("%23"),
            ':' => encoded.push_str("%3A"),
            other => encoded.push(other),
        }
    }
    encoded
}

pub fn decode_scope_value(value: &str) -> Option<String> {
    let mut decoded = String::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            let character = value[index..].chars().next()?;
            decoded.push(character);
            index += character.len_utf8();
            continue;
        }
        let code = value.get(index + 1..index + 3)?;
        let character = match code {
            "25" => '%',
            "2f" | "2F" => '/',
            "23" => '#',
            "3a" | "3A" => ':',
            _ => {
                decoded.push('%');
                index += 1;
                continue;
            }
        };
        decoded.push(character);
        index += 3;
    }
    (encode_scope_value(&decoded) == value).then_some(decoded)
}

pub fn encode_scope_id(id: &str) -> String {
    encode_scope_value(id)
}

pub fn decode_scope_id(segment: &str) -> Option<String> {
    decode_scope_value(segment)
}

pub fn parse_pattern(key: &str, what: &str) -> Result<ScopePattern, KnowledgeError> {
    let Some(colon) = key.find(':') else {
        return Err(error(format!(
            "{what} \"{key}\" must look like type:value with a lowercase type."
        )));
    };
    let kind = &key[..colon];
    if !valid_type(kind) {
        return Err(error(format!(
            "{what} \"{key}\" must look like type:value with a lowercase type."
        )));
    }
    let mut segments = Vec::new();
    let mut params = Vec::new();
    for part in key[colon + 1..].split(':') {
        if part.is_empty() || part.contains('/') || part.contains('#') {
            return Err(error(format!(
                "{what} \"{key}\" has an empty or invalid segment; segments can't contain \"/\" or \"#\"."
            )));
        }
        if let Some(param) = part.strip_prefix('$') {
            if !valid_param(part) {
                return Err(error(format!("{what} \"{key}\" has an invalid param {part}.")));
            }
            params.push(param.to_owned());
            segments.push(Segment::Param(param.to_owned()));
        } else {
            segments.push(Segment::Literal(part.to_owned()));
        }
    }
    let unique: BTreeSet<&String> = params.iter().collect();
    if unique.len() != params.len() {
        return Err(error(format!("{what} \"{key}\" repeats a param.")));
    }
    if !params.is_empty()
        && segments.iter().any(|segment| match segment {
            Segment::Literal(literal) => literal.contains('%'),
            Segment::Param(_) => false,
        })
    {
        return Err(error(format!(
            "{what} \"{key}\" has a literal containing \"%\"; only params take encoded values."
        )));
    }
    Ok(ScopePattern {
        key: key.to_owned(),
        kind: kind.to_owned(),
        segments,
        params,
    })
}

pub fn match_pattern(pattern: &ScopePattern, address: &str) -> Option<BTreeMap<String, String>> {
    let prefix = format!("{}:", pattern.kind);
    let rest = address.strip_prefix(&prefix)?;
    if rest.contains('/') || rest.contains('#') {
        return None;
    }
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() != pattern.segments.len() {
        return None;
    }
    let mut params = BTreeMap::new();
    for (segment, part) in pattern.segments.iter().zip(parts.iter()) {
        match segment {
            Segment::Literal(literal) => {
                if literal != part {
                    return None;
                }
            }
            Segment::Param(param) => {
                if part.is_empty() {
                    return None;
                }
                let decoded = decode_scope_value(part)?;
                params.insert(param.clone(), decoded);
            }
        }
    }
    Some(params)
}

pub fn bind_pattern(pattern: &ScopePattern, params: &BTreeMap<String, String>) -> Option<String> {
    let mut values = Vec::new();
    for segment in &pattern.segments {
        match segment {
            Segment::Literal(literal) => values.push(literal.clone()),
            Segment::Param(param) => {
                let value = params.get(param)?;
                if value.is_empty() {
                    return None;
                }
                values.push(encode_scope_value(value));
            }
        }
    }
    Some(format!("{}:{}", pattern.kind, values.join(":")))
}

pub fn pattern_prefix(pattern: &ScopePattern, params: &BTreeMap<String, String>) -> Option<String> {
    let mut prefix = format!("{}:", pattern.kind);
    for segment in &pattern.segments {
        match segment {
            Segment::Literal(literal) => {
                prefix.push_str(literal);
                prefix.push(':');
            }
            Segment::Param(param) => {
                let Some(value) = params.get(param) else {
                    break;
                };
                if value.is_empty() {
                    return None;
                }
                prefix.push_str(&encode_scope_value(value));
                prefix.push(':');
            }
        }
    }
    Some(prefix)
}

pub fn scope_address(pattern: &str, params: &BTreeMap<String, String>) -> Result<String, KnowledgeError> {
    let parsed = parse_pattern(pattern, "Knowledge scope pattern")?;
    bind_pattern(&parsed, params).ok_or_else(|| {
        error(format!(
            "Knowledge scope pattern \"{pattern}\" needs non-empty values for every param."
        ))
    })
}

fn sample_address(pattern: &ScopePattern) -> String {
    let params: BTreeMap<String, String> = pattern
        .params
        .iter()
        .enumerate()
        .map(|(index, param)| (param.clone(), format!("p{index}")))
        .collect();
    bind_pattern(pattern, &params).unwrap_or_else(|| pattern.key.clone())
}

fn patterns_overlap(left: &ScopePattern, right: &ScopePattern) -> bool {
    if left.kind != right.kind || left.segments.len() != right.segments.len() {
        return false;
    }
    left.segments.iter().zip(right.segments.iter()).all(|(a, b)| {
        match (a, b) {
            (Segment::Literal(x), Segment::Literal(y)) => x == y,
            _ => true,
        }
    })
}

fn object_field<'a>(value: &'a Value, field: &str) -> Option<&'a Value> {
    value.as_object().and_then(|object| object.get(field))
}

fn describe_rule(principal: &str, role: &str) -> String {
    format!("{{ principal: \"{principal}\", role: \"{role}\" }}")
}

impl CompiledScopes {
    pub fn compile(declarations: &Value) -> Result<Self, KnowledgeError> {
        Self::compile_with_references(declarations, true)
    }

    pub fn compile_with_references(
        declarations: &Value,
        check_references: bool,
    ) -> Result<Self, KnowledgeError> {
        let object = declarations.as_object().ok_or_else(|| {
            error("Knowledge scopes must be an object mapping scope patterns to declarations.")
        })?;
        let mut by_type: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut all: BTreeMap<String, Declaration> = BTreeMap::new();
        let mut order: Vec<String> = Vec::new();
        let mut concrete_entries: Vec<(String, Value)> = Vec::new();

        for (key, declaration) in object {
            let pattern = parse_pattern(key, "Knowledge scope key")?;
            if let Some(mint) = object_field(declaration, "mint") {
                let valid = mint.as_str() == Some("run-identity")
                    && pattern.kind == "agent"
                    && !pattern.params.is_empty()
                    && pattern.params.iter().all(|param| {
                        matches!(
                            param.as_str(),
                            "agentId" | "orgId" | "resourceId" | "role" | "teamId"
                        )
                    });
                if !valid {
                    return Err(error(format!(
                        "Knowledge scope \"{key}\" can mint only an agent pattern with mint: 'run-identity' and known parameters."
                    )));
                }
            }
            if pattern.params.is_empty() {
                concrete_entries.push((key.clone(), declaration.clone()));
                continue;
            }
            let existing = by_type.entry(pattern.kind.clone()).or_default();
            if let Some(overlap) = existing.iter().find(|candidate| {
                all.get(*candidate)
                    .is_some_and(|other| patterns_overlap(&other.pattern, &pattern))
            }) {
                return Err(error(format!(
                    "Knowledge scope patterns \"{overlap}\" and \"{key}\" overlap; patterns of a type must be pairwise disjoint."
                )));
            }
            existing.push(key.clone());
            order.push(key.clone());
            all.insert(
                key.clone(),
                Declaration {
                    key: key.clone(),
                    pattern,
                    mint_run_identity: object_field(declaration, "mint").and_then(Value::as_str)
                        == Some("run-identity"),
                    rules: Vec::new(),
                    denials: Vec::new(),
                    exclusive: Vec::new(),
                    belongs_to: None,
                    child: None,
                    children: Vec::new(),
                    item_type_access: BTreeMap::new(),
                },
            );
        }

        let mut compiled = CompiledScopes {
            declarations: all,
            concrete: BTreeMap::new(),
            by_type,
        };

        for (address, declaration) in &concrete_entries {
            let pattern = parse_pattern(address, "Knowledge scope key")?;
            let owner = compiled
                .by_type
                .get(&pattern.kind)
                .and_then(|candidates| {
                    candidates.iter().find(|candidate| {
                        match_pattern(&compiled.declarations[*candidate].pattern, address).is_some()
                    })
                })
                .cloned();
            let Some(owner) = owner else {
                return Err(error(format!(
                    "Knowledge scope \"{address}\" doesn't match a declared pattern; declare its pattern first."
                )));
            };
            let unsupported: Vec<&str> = ["belongsTo", "children", "pages"]
                .into_iter()
                .filter(|field| object_field(declaration, field).is_some())
                .collect();
            if !unsupported.is_empty() {
                return Err(error(format!(
                    "Knowledge scope \"{address}\" is an address of \"{owner}\" and can only add displayLabel, description, access, itemTypeAccess, pinnedContext and pinnedContextPriority; declare {} on \"{owner}\".",
                    unsupported.join(", ")
                )));
            }
            if object_field(declaration, "exclusive").is_some() {
                return Err(error(format!(
                    "Knowledge scope \"{address}\" is a concrete address; set exclusive on its declaration \"{owner}\" instead."
                )));
            }
            compiled.concrete.insert(
                address.clone(),
                ConcreteDeclaration {
                    rules: Vec::new(),
                    denials: Vec::new(),
                    item_type_access: BTreeMap::new(),
                },
            );
        }

        let mut raw_declarations: BTreeMap<String, Value> = object
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let mut children_to_add: Vec<(String, String)> = Vec::new();
        for key in order.clone() {
            let declaration = &object[&key];
            let mut names = BTreeSet::new();
            if let Some(children) = object_field(declaration, "children") {
                let children = children.as_array().ok_or_else(|| {
                    error(format!("Knowledge children on \"{key}\" must be a list."))
                })?;
                for child in children {
                    let name = object_field(child, "name")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            error(format!("Knowledge child scope of \"{key}\" needs a name."))
                        })?;
                    if !names.insert(name.to_owned()) {
                        return Err(error(format!(
                            "Knowledge child scope \"{name}\" of \"{key}\" is declared twice."
                        )));
                    }
                    if !valid_child_name(name) {
                        return Err(error(format!(
                            "Knowledge child scope \"{name}\" of \"{key}\" must be lowercase letters, digits, - or _."
                        )));
                    }
                    let child_key = format!("{key}/{name}");
                    raw_declarations.insert(child_key, child.clone());
                    children_to_add.push((key.clone(), name.to_owned()));
                }
            }
        }
        for (parent, name) in children_to_add {
            let parent_declaration = compiled.declarations[&parent].clone();
            let key = format!("{parent}/{name}");
            compiled.declarations.insert(
                key.clone(),
                Declaration {
                    key: key.clone(),
                    pattern: parent_declaration.pattern.clone(),
                    mint_run_identity: false,
                    rules: Vec::new(),
                    denials: Vec::new(),
                    exclusive: Vec::new(),
                    belongs_to: None,
                    child: Some((parent.clone(), name)),
                    children: Vec::new(),
                    item_type_access: BTreeMap::new(),
                },
            );
            compiled
                .declarations
                .get_mut(&parent)
                .ok_or_else(|| error("Missing parent declaration"))?
                .children
                .push(key);
        }

        let declaration_order: Vec<String> = {
            let mut keys: Vec<String> = compiled.declarations.keys().cloned().collect();
            keys.sort_by_key(|key| {
                let depth = compiled.declarations[key]
                    .child
                    .as_ref()
                    .map(|_| 1)
                    .unwrap_or(0);
                (depth, key.clone())
            });
            keys
        };

        for key in &declaration_order {
            let raw = raw_declarations.get(key).cloned().unwrap_or(Value::Null);
            let is_child = compiled.declarations[key].child.is_some();
            let parent_key = compiled.declarations[key]
                .child
                .as_ref()
                .map(|(parent, _)| parent.clone());
            if !is_child {
                if let Some(belongs_to) = object_field(&raw, "belongsTo").and_then(Value::as_str) {
                    let pattern = parse_pattern(
                        belongs_to,
                        &format!("Knowledge belongsTo on \"{key}\""),
                    )?;
                    if check_references && compiled.match_address(&sample_address(&pattern)).is_none() {
                        return Err(error(format!(
                            "Knowledge belongsTo \"{belongs_to}\" on \"{key}\" is not a declared scope type."
                        )));
                    }
                    compiled.declarations.get_mut(key).ok_or_else(|| error("Missing declaration"))?.belongs_to = Some(pattern);
                }
            }
            let target_params = compiled.declarations[key].pattern.params.clone();
            let belongs_to = if is_child {
                parent_key
                    .as_ref()
                    .and_then(|parent| compiled.declarations[parent].belongs_to.clone())
            } else {
                compiled.declarations[key].belongs_to.clone()
            };
            let access = object_field(&raw, "access");
            let (rules, denials) = compile_access(
                &compiled,
                key,
                access,
                &target_params,
                belongs_to.as_ref(),
                compiled.declarations[key].pattern.params.is_empty(),
                check_references,
            )?;
            let inherited = parent_key
                .as_ref()
                .map(|parent| compiled.declarations[parent].denials.clone())
                .unwrap_or_default();
            let exclusive = if let Some(parent) = &parent_key {
                compiled.declarations[parent].exclusive.clone()
            } else {
                compile_exclusive(
                    key,
                    &compiled.declarations[key].pattern,
                    object_field(&raw, "exclusive"),
                )?
            };
            let declaration = compiled.declarations.get_mut(key).ok_or_else(|| error("Missing declaration"))?;
            declaration.rules = rules;
            declaration.denials = inherited.into_iter().chain(denials).collect();
            declaration.exclusive = exclusive;
        }

        for (address, raw) in &concrete_entries {
            let matched = compiled.match_address(address).ok_or_else(|| {
                error(format!("Knowledge scope \"{address}\" doesn't match a declared pattern."))
            })?;
            if matched.declaration == *address {
                continue;
            }
            let params: Vec<String> = matched.params.keys().cloned().collect();
            let (rules, denials) = compile_access(
                &compiled,
                address,
                object_field(raw, "access"),
                &params,
                None,
                true,
                check_references,
            )?;
            let entry = compiled.concrete.get_mut(address).ok_or_else(|| error("Missing concrete entry"))?;
            entry.rules = rules;
            entry.denials = denials;
        }

        compiled.check_keep_apart()?;

        for key in &declaration_order {
            let raw = raw_declarations.get(key).cloned().unwrap_or(Value::Null);
            let (target_params, belongs_to) = if let Some((parent, _)) = &compiled.declarations[key].child {
                (
                    compiled.declarations[parent].pattern.params.clone(),
                    compiled.declarations[parent].belongs_to.clone(),
                )
            } else {
                (
                    compiled.declarations[key].pattern.params.clone(),
                    compiled.declarations[key].belongs_to.clone(),
                )
            };
            let item_types = compile_item_type_access(
                &compiled,
                key,
                object_field(&raw, "itemTypeAccess"),
                &target_params,
                belongs_to.as_ref(),
                compiled.declarations[key].pattern.params.is_empty(),
                check_references,
            )?;
            compiled
                .declarations
                .get_mut(key)
                .ok_or_else(|| error("Missing declaration"))?
                .item_type_access = item_types;
        }
        for (address, raw) in &concrete_entries {
            let matched = compiled.match_address(address).ok_or_else(|| error("Invalid concrete scope"))?;
            if matched.declaration == *address {
                continue;
            }
            let params: Vec<String> = matched.params.keys().cloned().collect();
            let added = compile_item_type_access(
                &compiled,
                address,
                object_field(raw, "itemTypeAccess"),
                &params,
                None,
                true,
                check_references,
            )?;
            for item_type in added.keys() {
                if compiled.declarations[&matched.declaration]
                    .item_type_access
                    .contains_key(item_type)
                {
                    return Err(error(format!(
                        "Knowledge itemTypeAccess \"{item_type}\" on \"{address}\" redefines a type \"{}\" already lists; a concrete address may only add types.",
                        matched.declaration
                    )));
                }
            }
            compiled
                .concrete
                .get_mut(address)
                .ok_or_else(|| error("Missing concrete entry"))?
                .item_type_access = added;
        }

        Ok(compiled)
    }

    pub fn match_address(&self, address: &str) -> Option<ScopeMatch> {
        if let Some(slash) = address.rfind('/') {
            let parent_address = &address[..slash];
            let child_name = &address[slash + 1..];
            if let Some(parent) = self.match_address(parent_address) {
                let parent_declaration = &self.declarations[&parent.declaration];
                let child_key = parent_declaration.children.iter().find(|key| {
                    self.declarations[*key]
                        .child
                        .as_ref()
                        .is_some_and(|(_, name)| name == child_name)
                });
                if let Some(child_key) = child_key {
                    return Some(ScopeMatch {
                        declaration: child_key.clone(),
                        params: parent.params,
                        concrete_rules: Vec::new(),
                        concrete_denials: parent.concrete_denials,
                    });
                }
            }
        }
        let colon = address.find(':')?;
        let kind = &address[..colon];
        let extra = self.concrete.get(address);
        for candidate in self.by_type.get(kind).into_iter().flatten() {
            let declaration = &self.declarations[candidate.as_str()];
            let Some(params) = match_pattern(&declaration.pattern, address) else {
                continue;
            };
            return Some(ScopeMatch {
                declaration: candidate.clone(),
                params,
                concrete_rules: extra.map(|entry| entry.rules.clone()).unwrap_or_default(),
                concrete_denials: extra.map(|entry| entry.denials.clone()).unwrap_or_default(),
            });
        }
        None
    }

    fn principal_pattern(
        &self,
        principal: &str,
        target: &str,
        check_references: bool,
    ) -> Result<ScopePattern, KnowledgeError> {
        let pattern = parse_pattern(principal, &format!("Knowledge rule principal on \"{target}\""))?;
        if check_references && self.match_address(&sample_address(&pattern)).is_none() {
            return Err(error(format!(
                "Knowledge rule principal \"{principal}\" on \"{target}\" is not a declared scope type; declare it or fix the typo."
            )));
        }
        Ok(pattern)
    }

    pub fn run_scopes(&self, scopes: &[String]) -> Result<Vec<String>, KnowledgeError> {
        let mut accepted = Vec::new();
        for scope in scopes {
            let mut matched = false;
            for declaration in self.declarations.values() {
                if declaration.child.is_some() {
                    continue;
                }
                if match_pattern(&declaration.pattern, scope).is_some() {
                    matched = true;
                    break;
                }
            }
            if !matched {
                return Err(error(format!(
                    "Knowledge run scope \"{scope}\" does not match a declared scope type. Declare it in Knowledge `scopes` (for Memory's resource:/thread: scopes, spread `...knowledgeMemoryScopes()`), and encode ids containing \":\", \"/\", \"#\" or \"%\" with encodeKnowledgeScopeId."
                )));
            }
            if !accepted.contains(scope) {
                accepted.push(scope.clone());
            }
        }
        Ok(accepted)
    }

    fn parent_params<'a>(
        &self,
        declaration_key: &str,
        parent_address: ParentAddress<'a>,
    ) -> ParentParams {
        let declaration = &self.declarations[declaration_key];
        let owner = declaration
            .child
            .as_ref()
            .map(|(parent, _)| parent.as_str())
            .unwrap_or(declaration_key);
        let Some(belongs_to) = self.declarations[owner].belongs_to.as_ref() else {
            return ParentParams::Missing;
        };
        match parent_address {
            ParentAddress::Unknown => ParentParams::Unknown,
            ParentAddress::None => ParentParams::Null,
            ParentAddress::Address(address) => match match_pattern(belongs_to, address) {
                Some(params) => ParentParams::Bound(params),
                None => ParentParams::Unknown,
            },
        }
    }

    fn bind_declaration(&self, declaration_key: &str, params: &BTreeMap<String, String>) -> Option<String> {
        let declaration = &self.declarations[declaration_key];
        if let Some((parent, name)) = &declaration.child {
            let parent = self.bind_declaration(parent, params)?;
            return Some(format!("{parent}/{name}"));
        }
        if declaration.pattern.params.is_empty() {
            return Some(declaration.key.clone());
        }
        bind_pattern(&declaration.pattern, params)
    }

    pub fn rule_sources(&self) -> Vec<RuleSource<'_>> {
        let mut sources: Vec<RuleSource<'_>> = self
            .declarations
            .values()
            .map(|declaration| RuleSource {
                declaration,
                rules: &declaration.rules,
                address: None,
            })
            .collect();
        for (address, entry) in &self.concrete {
            if let Some(matched) = self.match_address(address) {
                if matched.declaration != *address {
                    sources.push(RuleSource {
                        declaration: &self.declarations[&matched.declaration],
                        rules: &entry.rules,
                        address: Some(address),
                    });
                }
            }
        }
        sources
    }

    fn denials_for<'a>(
        &self,
        denials: impl Iterator<Item = &'a AccessDenial>,
        principals: &[String],
        params: &BTreeMap<String, String>,
        parent_params: ParentParams,
    ) -> Vec<MatchedDenial> {
        let mut found = Vec::new();
        for denial in denials {
            for principal in principals {
                let Some(bound) = match_pattern(&denial.principal, principal) else {
                    continue;
                };
                let fits = denial.bound.iter().all(|param| {
                    params.get(param).is_none_or(|value| bound.get(param) == Some(value))
                }) && denial.parent_bound.iter().all(|param| match &parent_params {
                    ParentParams::Unknown | ParentParams::Missing | ParentParams::Null => true,
                    ParentParams::Bound(values) => values.get(param) == bound.get(param),
                });
                if fits {
                    found.push(MatchedDenial {
                        principal: principal.clone(),
                        rule: denial.principal.key.clone(),
                        declared_on: denial.declared_on.clone(),
                    });
                }
            }
        }
        found
    }

    pub fn address_denied(&self, principals: &[String], address: &str) -> bool {
        let Some(matched) = self.match_address(address) else {
            return false;
        };
        !self
            .denials_for(
                self.declarations[&matched.declaration]
                    .denials
                    .iter()
                    .chain(matched.concrete_denials.iter()),
                principals,
                &matched.params,
                ParentParams::Unknown,
            )
            .is_empty()
    }

    fn held_reach_from<'a>(
        &'a self,
        principals: &[String],
        sources: &[RuleSource<'a>],
        min_role: KnowledgeRole,
        apply_scope_denials: bool,
    ) -> HeldReach {
        let mut reach = HeldReach::default();
        let held: BTreeSet<&String> = principals.iter().collect();
        let _ = held;
        for principal in principals {
            let held_match = self.match_address(principal);
            for source in sources {
                let declaration = source.declaration;
                for rule in source.rules {
                    if !rule.role.at_least(min_role) {
                        continue;
                    }
                    let mut add_address = |address: Option<String>| {
                        if let Some(address) = address {
                            if !apply_scope_denials || !self.address_denied(principals, &address) {
                                reach.addresses.insert(address);
                            }
                        }
                    };
                    if rule.reach == RuleReach::SelfScope {
                        if let Some(matched) = &held_match {
                            if matched.declaration == declaration.key
                                && (source.address.is_none() || source.address == Some(principal.as_str()))
                            {
                                add_address(Some(principal.clone()));
                            }
                        }
                        continue;
                    }
                    let Some(pattern) = rule.principal.as_ref() else { continue };
                    let Some(params) = match_pattern(pattern, principal) else {
                        continue;
                    };
                    if let Some(address) = source.address {
                        let Some(matched) = self.match_address(address) else {
                            continue;
                        };
                        if bind_pattern(
                            pattern,
                            &matched.params,
                        )
                        .as_deref()
                        == Some(principal.as_str())
                        {
                            add_address(Some(address.to_owned()));
                        }
                        continue;
                    }
                    match rule.reach {
                        RuleReach::Exact => add_address(self.bind_declaration(&declaration.key, &params)),
                        RuleReach::Prefix => {
                            if apply_scope_denials
                                && !self
                                    .denials_for(
                                        declaration.denials.iter(),
                                        principals,
                                        &params,
                                        ParentParams::Unknown,
                                    )
                                    .is_empty()
                            {
                                continue;
                            }
                            if let Some(prefix) = pattern_prefix(&declaration.pattern, &params) {
                                reach.prefixes.insert(
                                    format!("{}\n{prefix}", declaration.key),
                                    ReachPrefix {
                                        declaration: declaration.key.clone(),
                                        prefix,
                                        params,
                                    },
                                );
                            }
                        }
                        RuleReach::BelongsTo => {
                            if apply_scope_denials
                                && !self
                                    .denials_for(
                                        declaration.denials.iter(),
                                        principals,
                                        &BTreeMap::new(),
                                        ParentParams::Bound(params.clone()),
                                    )
                                    .is_empty()
                            {
                                continue;
                            }
                            let Some(parent) = declaration
                                .belongs_to
                                .as_ref()
                                .and_then(|belongs_to| bind_pattern(belongs_to, &params))
                            else {
                                continue;
                            };
                            reach
                                .parents
                                .entry(parent)
                                .or_default()
                                .insert(declaration.key.clone());
                        }
                        RuleReach::SelfScope => {}
                    }
                }
            }
        }
        reach
    }

    pub fn held_reach(&self, principals: &[String]) -> HeldReach {
        self.held_reach_from(principals, &self.rule_sources(), KnowledgeRole::Viewer, true)
    }

    pub fn read_scope(
        &self,
        principals: &[String],
        min_role: KnowledgeRole,
        lookup_parents: &BTreeMap<String, String>,
    ) -> KnowledgeReadScope {
        let reach = self.held_reach_from(principals, &self.rule_sources(), min_role, true);
        let mut scope = KnowledgeReadScope {
            addresses: reach.addresses.into_iter().collect(),
            prefixes: reach.prefixes.into_values().collect(),
            children: Vec::new(),
        };
        for (parent, declarations) in reach.parents {
            if let Some(parent_id) = lookup_parents.get(&parent) {
                for declaration in declarations {
                    scope.children.push(ReachChild {
                        declaration,
                        parent_id: parent_id.clone(),
                    });
                }
            }
        }
        scope
    }

    pub fn assert_exclusive(&self, principals: &[String]) -> Result<(), ExclusiveConflict> {
        let reach = self.held_reach(principals);
        let mut groups: BTreeMap<String, (Vec<String>, BTreeMap<String, String>)> = BTreeMap::new();
        let mut count = |declaration: &Declaration, params: &BTreeMap<String, String>, address: &str| {
            for group in &declaration.exclusive {
                let values: Vec<&str> = group
                    .params
                    .iter()
                    .map(|param| params.get(param).map(String::as_str))
                    .collect::<Option<Vec<_>>>()
                    .unwrap_or_default();
                if values.len() != group.params.len() {
                    continue;
                }
                let key = serde_json::to_string(&values).unwrap_or_default();
                let entry = groups
                    .entry(group.id.clone())
                    .or_insert_with(|| (group.params.clone(), BTreeMap::new()));
                entry.1.entry(key).or_insert_with(|| address.to_owned());
            }
        };
        for address in principals.iter().chain(reach.addresses.iter()) {
            if let Some(matched) = self.match_address(address) {
                count(
                    &self.declarations[&matched.declaration],
                    &matched.params,
                    address,
                );
            }
        }
        for prefix in reach.prefixes.values() {
            count(
                &self.declarations[&prefix.declaration],
                &prefix.params,
                &format!("{}*", prefix.prefix),
            );
        }
        for (_, (params, by_key)) in groups {
            if by_key.len() < 2 {
                continue;
            }
            let addresses: Vec<String> = by_key.values().take(5).cloned().collect();
            return Err(ExclusiveConflict {
                message: format!(
                    "Knowledge run reaches more than one \"{}\" ({}); scopes in an exclusive group must stay apart. Run with one of them.",
                    params.join(", "),
                    addresses.join(", ")
                ),
                group: params,
                addresses,
            });
        }
        Ok(())
    }

    pub fn denials_on(
        &self,
        principals: &[String],
        address: &str,
        parent_address: ParentAddress<'_>,
    ) -> Vec<MatchedDenial> {
        let Some(matched) = self.match_address(address) else {
            return Vec::new();
        };
        let declaration = &self.declarations[&matched.declaration];
        let parent_params = self.parent_params(&matched.declaration, parent_address);
        self.denials_for(
            declaration
                .denials
                .iter()
                .chain(matched.concrete_denials.iter()),
            principals,
            &matched.params,
            parent_params,
        )
    }

    pub fn scope_denials(&self, address: &str, parent_address: ParentAddress<'_>) -> Vec<ScopeDenial> {
        let Some(matched) = self.match_address(address) else {
            return Vec::new();
        };
        let declaration = &self.declarations[&matched.declaration];
        let parent_params = self.parent_params(&matched.declaration, parent_address);
        let mut seen = BTreeSet::new();
        let mut found = Vec::new();
        for denial in declaration
            .denials
            .iter()
            .chain(matched.concrete_denials.iter())
        {
            let mut values = Vec::new();
            for segment in &denial.principal.segments {
                match segment {
                    Segment::Literal(literal) => values.push(literal.clone()),
                    Segment::Param(param) => {
                        let value = if denial.bound.contains(param) {
                            matched.params.get(param)
                        } else if denial.parent_bound.contains(param) {
                            match &parent_params {
                                ParentParams::Bound(params) => params.get(param),
                                _ => None,
                            }
                        } else {
                            None
                        };
                        values.push(
                            value
                                .map(|value| encode_scope_value(value))
                                .unwrap_or_else(|| format!("${param}")),
                        );
                    }
                }
            }
            let principal = format!("{}:{}", denial.principal.kind, values.join(":"));
            let key = format!("{principal}\n{}", denial.declared_on);
            if seen.insert(key) {
                found.push(ScopeDenial {
                    principal,
                    declared_on: denial.declared_on.clone(),
                });
            }
        }
        found
    }

    fn grants_from_rules(
        &self,
        principals: Option<&BTreeSet<String>>,
        matched: &ScopeMatch,
        address: &str,
        parent_params: ParentParams,
        rules: Option<(&[AccessRule], &[AccessRule])>,
    ) -> Vec<AccessGrant> {
        let held = principals;
        let declaration = &self.declarations[&matched.declaration];
        let mut grants = Vec::new();
        let sources: [(&[AccessRule], &str); 2] = match rules {
            Some((own, concrete)) => [(own, declaration.key.as_str()), (concrete, address)],
            None => [
                (&declaration.rules, declaration.key.as_str()),
                (&matched.concrete_rules, address),
            ],
        };
        for (rules, label) in sources {
            for rule in rules {
                let (principal, via) = match rule.reach {
                    RuleReach::SelfScope => (Some(address.to_owned()), "self"),
                    RuleReach::BelongsTo => (
                        match &parent_params {
                            ParentParams::Bound(params) => rule.principal.as_ref().and_then(|pattern| bind_pattern(pattern, params)),
                            _ => None,
                        },
                        "belongsTo",
                    ),
                    RuleReach::Exact | RuleReach::Prefix => (
                        rule.principal.as_ref().and_then(|pattern| bind_pattern(pattern, &matched.params)),
                        "rule",
                    ),
                };
                if let Some(principal) = principal {
                    if held.is_none_or(|held| held.contains(&principal)) {
                        grants.push(AccessGrant {
                            principal,
                            role: rule.role,
                            rule: label.to_owned(),
                            via,
                        });
                    }
                }
            }
        }
        grants
    }

    pub fn grants_any(&self, address: &str, parent_address: ParentAddress<'_>) -> Vec<AccessGrant> {
        let Some(matched) = self.match_address(address) else {
            return Vec::new();
        };
        let parent_params = self.parent_params(&matched.declaration, parent_address);
        self.grants_from_rules(None, &matched, address, parent_params, None)
    }

    pub fn grants_on(
        &self,
        principals: &[String],
        address: &str,
        parent_address: ParentAddress<'_>,
    ) -> Vec<AccessGrant> {
        let Some(matched) = self.match_address(address) else {
            return Vec::new();
        };
        if !self
            .denials_on(principals, address, parent_address)
            .is_empty()
        {
            return Vec::new();
        }
        let parent_params = self.parent_params(&matched.declaration, parent_address);
        let held: BTreeSet<String> = principals.iter().cloned().collect();
        self.grants_from_rules(Some(&held), &matched, address, parent_params, None)
    }

    pub fn role_on(
        &self,
        principals: &[String],
        address: &str,
        parent_address: ParentAddress<'_>,
    ) -> Option<KnowledgeRole> {
        self.grants_on(principals, address, parent_address)
            .into_iter()
            .map(|grant| grant.role)
            .max()
    }

    pub fn role_on_rules(
        &self,
        principals: &[String],
        address: &str,
        parent_address: ParentAddress<'_>,
        rules: (&[AccessRule], &[AccessRule]),
    ) -> Option<KnowledgeRole> {
        let Some(matched) = self.match_address(address) else {
            return None;
        };
        if !self
            .denials_on(principals, address, parent_address)
            .is_empty()
        {
            return None;
        }
        let parent_params = self.parent_params(&matched.declaration, parent_address);
        let held: BTreeSet<String> = principals.iter().cloned().collect();
        self.grants_from_rules(Some(&held), &matched, address, parent_params, Some(rules))
            .into_iter()
            .map(|grant| grant.role)
            .max()
    }

    pub fn run_principals(&self, identity: &KnowledgeRunIdentity<'_>) -> Result<Vec<String>, KnowledgeError> {
        let mut memory = Vec::new();
        if let Some(resource_id) = identity.resource_id {
            memory.push(scope_address(
                "resource:$resourceId",
                &BTreeMap::from([("resourceId".to_owned(), resource_id.to_owned())]),
            )?);
        }
        if let Some(thread_id) = identity.thread_id {
            memory.push(scope_address(
                "thread:$threadId",
                &BTreeMap::from([("threadId".to_owned(), thread_id.to_owned())]),
            )?);
        }
        if identity.run_scopes.is_empty() && memory.is_empty() {
            return Err(error(
                "Knowledge tools need run scopes: declare `scopes` in the agent configuration, or run it with Memory.",
            ));
        }
        for address in &memory {
            if self.match_address(address).is_none() {
                return Err(error(format!(
                    "Knowledge run scope \"{address}\" does not match a declared scope type. Declare it in Knowledge `scopes` (for Memory's resource:/thread: scopes, spread `...knowledgeMemoryScopes()`)."
                )));
            }
        }
        let scopes = self.run_scopes(identity.run_scopes)?;
        let minted = self.mint_agent_scopes(&scopes, identity);
        let mut principals: Vec<String> = scopes;
        principals.extend(memory);
        principals.extend(minted);
        principals.sort();
        principals.dedup();
        self.assert_exclusive(&principals).map_err(|conflict| {
            error(conflict.message)
        })?;
        for principal in &principals {
            if self.match_address(principal).is_none() {
                return Err(error(format!(
                    "Knowledge run scope \"{principal}\" does not match a declared scope type."
                )));
            }
        }
        Ok(principals)
    }

    pub fn mint_agent_scopes(
        &self,
        scopes: &[String],
        identity: &KnowledgeRunIdentity<'_>,
    ) -> Vec<String> {
        let mut params = BTreeMap::new();
        if let Some(agent_id) = identity.agent_id {
            params.insert("agentId".to_owned(), agent_id.to_owned());
        }
        if let Some(resource_id) = identity.resource_id {
            params.insert("resourceId".to_owned(), resource_id.to_owned());
        }
        if let Some(role) = identity.persona_role {
            if !role.is_empty() {
                params.insert("role".to_owned(), role.to_owned());
            }
        }
        if let Some(team_id) = identity.persona_team_id {
            if !team_id.is_empty() {
                params.insert("teamId".to_owned(), team_id.to_owned());
            }
        }
        let orgs: Vec<String> = scopes
            .iter()
            .filter_map(|scope| {
                let rest = scope.strip_prefix("org:")?;
                if rest.contains(':') {
                    return None;
                }
                decode_scope_value(rest)
            })
            .collect();
        let mut minted = Vec::new();
        for declaration in self.declarations.values() {
            if !declaration.mint_run_identity {
                continue;
            }
            let bindings: Vec<BTreeMap<String, String>> = if declaration.pattern.params.contains(&"orgId".to_owned()) {
                orgs.iter()
                    .map(|org_id| {
                        let mut binding = params.clone();
                        binding.insert("orgId".to_owned(), org_id.clone());
                        binding
                    })
                    .collect()
            } else {
                vec![params.clone()]
            };
            for binding in bindings {
                if let Some(address) = bind_pattern(&declaration.pattern, &binding) {
                    minted.push(address);
                }
            }
        }
        minted
    }

    fn check_keep_apart(&self) -> Result<(), KnowledgeError> {
        let grant_binds = |rule: &AccessRule, declaration: &Declaration| -> Vec<String> {
            match rule.reach {
                RuleReach::SelfScope | RuleReach::Exact => declaration.pattern.params.clone(),
                RuleReach::Prefix => rule
                    .principal
                    .as_ref()
                    .map(|pattern| pattern.params.clone())
                    .unwrap_or_default(),
                RuleReach::BelongsTo => rule
                    .principal
                    .as_ref()
                    .map(|pattern| {
                        pattern
                            .params
                            .iter()
                            .map(|param| format!("^{param}"))
                            .collect()
                    })
                    .unwrap_or_default(),
            }
        };
        let denial_binds = |denial: &AccessDenial| -> Vec<String> {
            denial
                .bound
                .iter()
                .cloned()
                .chain(denial.parent_bound.iter().map(|param| format!("^{param}")))
                .collect()
        };
        let partial = |target: &str, denial: &AccessDenial, rule: &AccessRule| {
            error(format!(
                "Knowledge rule {} on \"{target}\" would hide only part of what {} grants. Bind no more of \"{target}\"'s params in the \"none\" principal than its grants bind.",
                describe_rule(&denial.principal.key, "none"),
                describe_rule(
                    &rule.principal.as_ref().map(|p| p.key.clone()).unwrap_or_else(|| "self".to_owned()),
                    rule.role.as_str()
                )
            ))
        };
        let dead = |target: &str, rule: &AccessRule, denial: &AccessDenial| {
            error(format!(
                "Knowledge rule {} on \"{target}\" can never apply: a \"none\" rule for the same principal on \"{}\" denies it. Remove one of them.",
                describe_rule(
                    &rule.principal.as_ref().map(|p| p.key.clone()).unwrap_or_else(|| "self".to_owned()),
                    rule.role.as_str()
                ),
                denial.declared_on
            ))
        };

        for declaration in self.declarations.values() {
            for rule in &declaration.rules {
                let binds = grant_binds(rule, declaration);
                for denial in &declaration.denials {
                    if rule.principal.as_ref().is_some_and(|pattern| pattern.key == denial.principal.key) {
                        return Err(dead(&declaration.key, rule, denial));
                    }
                    if !denial_binds(denial)
                        .iter()
                        .all(|param| binds.contains(param))
                    {
                        return Err(partial(&declaration.key, denial, rule));
                    }
                }
                if rule.reach == RuleReach::SelfScope {
                    continue;
                }
                for group in &declaration.exclusive {
                    let missing: Vec<&String> = group
                        .params
                        .iter()
                        .filter(|param| !binds.contains(param))
                        .collect();
                    if !missing.is_empty() {
                        let names = missing
                            .iter()
                            .map(|param| format!("${param}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Err(error(format!(
                            "Knowledge rule {} on exclusive scope \"{}\" would reach every \"{names}\" at once. Bind \"{names}\" in the principal, or remove the rule.",
                            describe_rule(
                                &rule.principal.as_ref().map(|p| p.key.clone()).unwrap_or_else(|| "self".to_owned()),
                                rule.role.as_str()
                            ),
                            declaration.key
                        )));
                    }
                }
            }
        }

        for (address, entry) in &self.concrete {
            let matched = self.match_address(address).ok_or_else(|| error("Invalid concrete scope"))?;
            let declaration = &self.declarations[&matched.declaration];
            let denials: Vec<AccessDenial> = if declaration.key == *address {
                entry.denials.clone()
            } else {
                declaration
                    .denials
                    .iter()
                    .chain(entry.denials.iter())
                    .cloned()
                    .collect()
            };
            if declaration.key != *address {
                for rule in &entry.rules {
                    let binds = grant_binds(rule, declaration);
                    for denial in &denials {
                        if denial.principal.key
                            == rule.principal.as_ref().map(|pattern| pattern.key.clone()).unwrap_or_default()
                        {
                            return Err(dead(address, rule, denial));
                        }
                        if !denial_binds(denial)
                            .iter()
                            .all(|param| binds.contains(param))
                        {
                            return Err(partial(address, denial, rule));
                        }
                    }
                }
            }
            if entry.denials.is_empty() || declaration.key == *address {
                continue;
            }
            for target in std::iter::once(&declaration.key).chain(declaration.children.iter()) {
                let target_declaration = &self.declarations[target];
                if let Some(wide) = target_declaration.rules.iter().find(|rule| {
                    matches!(rule.reach, RuleReach::Prefix | RuleReach::BelongsTo)
                }) {
                    return Err(partial(address, &entry.denials[0], wide));
                }
            }
        }
        Ok(())
    }
}

fn compile_access(
    compiled: &CompiledScopes,
    target: &str,
    access: Option<&Value>,
    target_params: &[String],
    belongs_to: Option<&ScopePattern>,
    is_concrete: bool,
    check_references: bool,
) -> Result<(Vec<AccessRule>, Vec<AccessDenial>), KnowledgeError> {
    let mut rules = Vec::new();
    let mut denials = Vec::new();
    let Some(access) = access else {
        return Ok((rules, denials));
    };
    let entries = access.as_array().ok_or_else(|| {
        error(format!("Knowledge access on \"{target}\" must be a list of rules."))
    })?;
    for entry in entries {
        let principal = object_field(entry, "principal")
            .and_then(Value::as_str)
            .ok_or_else(|| error(format!("Knowledge rule on \"{target}\" needs a principal.")))?;
        let role = object_field(entry, "role")
            .and_then(Value::as_str)
            .ok_or_else(|| error(format!("Knowledge rule on \"{target}\" needs a role.")))?;
        if role == "none" {
            if principal == "self" {
                return Err(error(format!(
                    "Knowledge rule {} on \"{target}\" would hide the scope from itself; name another principal.",
                    describe_rule(principal, role)
                )));
            }
            let pattern = compiled.principal_pattern(principal, target, check_references)?;
            let bound: Vec<String> = pattern
                .params
                .iter()
                .filter(|param| target_params.contains(param))
                .cloned()
                .collect();
            let parent_bound: Vec<String> = pattern
                .params
                .iter()
                .filter(|param| {
                    !target_params.contains(param)
                        && belongs_to.is_some_and(|parent| parent.params.contains(param))
                })
                .cloned()
                .collect();
            denials.push(AccessDenial {
                principal: pattern,
                bound,
                parent_bound,
                declared_on: target.to_owned(),
            });
            continue;
        }
        let Some(role) = KnowledgeRole::parse(role) else {
            return Err(error(format!(
                "Knowledge rule on \"{target}\" has unknown role \"{role}\"."
            )));
        };
        if principal == "self" {
            rules.push(AccessRule {
                principal: None,
                role,
                reach: RuleReach::SelfScope,
            });
            continue;
        }
        let pattern = compiled.principal_pattern(principal, target, check_references)?;
        let bound = &pattern.params;
        let unbindable: Vec<&String> = bound
            .iter()
            .filter(|param| {
                !target_params.contains(param)
                    && !belongs_to.is_some_and(|parent| parent.params.contains(param))
            })
            .collect();
        if !unbindable.is_empty() {
            return Err(error(format!(
                "Knowledge rule principal \"{principal}\" on \"{target}\" uses {}, which \"{target}\" can't bind from its address or belongsTo.",
                unbindable
                    .iter()
                    .map(|param| format!("${param}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        let reach = if is_concrete
            || (bound.len() == target_params.len()
                && bound.iter().all(|param| target_params.contains(param)))
        {
            RuleReach::Exact
        } else {
            let leading = &target_params[..bound.len().min(target_params.len())];
            if bound.len() <= target_params.len()
                && bound.iter().all(|param| leading.contains(param))
            {
                RuleReach::Prefix
            } else if belongs_to.is_some_and(|parent| {
                parent.params.len() == bound.len()
                    && bound.iter().all(|param| parent.params.contains(param))
            }) {
                RuleReach::BelongsTo
            } else {
                return Err(error(format!(
                    "Knowledge rule principal \"{principal}\" on \"{target}\" would reach scopes that aren't an address prefix; reorder \"{target}\"'s params so the bound ones come first, or bind them through belongsTo."
                )));
            }
        };
        rules.push(AccessRule {
            principal: Some(pattern),
            role,
            reach,
        });
    }
    Ok((rules, denials))
}

fn compile_exclusive(
    key: &str,
    pattern: &ScopePattern,
    exclusive: Option<&Value>,
) -> Result<Vec<ExclusiveGroup>, KnowledgeError> {
    let Some(exclusive) = exclusive else {
        return Ok(Vec::new());
    };
    if exclusive.as_bool() == Some(true) {
        return Ok(vec![ExclusiveGroup {
            id: key.to_owned(),
            params: pattern.params.clone(),
            label: key.to_owned(),
        }]);
    }
    let invalid = || {
        error(format!(
            "Knowledge scope \"{key}\" has an empty or invalid exclusive group; use true, {{ by: '$param' }} or a non-empty list of distinct $params."
        ))
    };
    let groups: Vec<&Value> = match exclusive {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    if groups.is_empty() {
        return Err(invalid());
    }
    let mut compiled = Vec::new();
    let mut ids = BTreeSet::new();
    for group in groups {
        let by = object_field(group, "by");
        let names: Vec<&str> = match by {
            Some(Value::String(name)) => vec![name.as_str()],
            Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        let valid_count = match by {
            Some(Value::Array(items)) => items.len() == names.len(),
            _ => true,
        };
        let unique: BTreeSet<&str> = names.iter().copied().collect();
        if names.is_empty()
            || !valid_count
            || unique.len() != names.len()
            || names.iter().any(|name| !valid_param(name))
        {
            return Err(invalid());
        }
        let mut params: Vec<String> = names
            .iter()
            .map(|name| name.trim_start_matches('$').to_owned())
            .collect();
        params.sort();
        let missing: Vec<&String> = params
            .iter()
            .filter(|param| !pattern.params.contains(param))
            .collect();
        if !missing.is_empty() {
            return Err(error(format!(
                "Knowledge scope \"{key}\" declares exclusive by \"{}\", which \"{key}\" does not have.",
                missing
                    .iter()
                    .map(|param| format!("${param}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        let id = params
            .iter()
            .map(|param| format!("${param}"))
            .collect::<Vec<_>>()
            .join(",");
        if !ids.insert(id.clone()) {
            return Err(invalid());
        }
        compiled.push(ExclusiveGroup {
            id: id.clone(),
            params,
            label: id,
        });
    }
    Ok(compiled)
}

fn compile_item_type_access(
    compiled: &CompiledScopes,
    owner: &str,
    item_type_access: Option<&Value>,
    target_params: &[String],
    belongs_to: Option<&ScopePattern>,
    is_concrete: bool,
    check_references: bool,
) -> Result<BTreeMap<String, ItemTypeAccess>, KnowledgeError> {
    let mut result = BTreeMap::new();
    let Some(value) = item_type_access else {
        return Ok(result);
    };
    let object = value.as_object().ok_or_else(|| {
        error(format!(
            "Knowledge itemTypeAccess on \"{owner}\" must map item types to {{ access, inheritAccess? }}."
        ))
    })?;
    if object.len() > 50 {
        return Err(error(format!(
            "Knowledge itemTypeAccess on \"{owner}\" lists {} item types; at most 50.",
            object.len()
        )));
    }
    for (item_type, entry) in object {
        if !valid_child_name(item_type) || item_type.chars().count() > 64 {
            return Err(error(format!(
                "Knowledge itemTypeAccess key \"{item_type}\" on \"{owner}\" must be an item type key: lowercase letters, digits, \"_\" or \"-\", at most 64."
            )));
        }
        let access = object_field(entry, "access").and_then(Value::as_array);
        let Some(_) = access else {
            return Err(error(format!(
                "Knowledge itemTypeAccess \"{item_type}\" on \"{owner}\" must be {{ access: [...], inheritAccess? }} with access rules like the scope's."
            )));
        };
        if object_field(entry, "inheritAccess").is_some_and(|value| !value.is_boolean()) {
            return Err(error(format!(
                "Knowledge itemTypeAccess \"{item_type}\" on \"{owner}\" has a non-boolean inheritAccess."
            )));
        }
        if object_field(entry, "access")
            .and_then(Value::as_array)
            .is_some_and(|rules| {
                rules.iter().any(|rule| {
                    object_field(rule, "role").and_then(Value::as_str) == Some("none")
                })
            })
        {
            return Err(error(format!(
                "Knowledge rule on item type \"{owner} itemTypeAccess.{item_type}\" can't use role \"none\"; put it on the scope's access, which hides the scope's items too."
            )));
        }
        let (rules, _) = compile_access(
            compiled,
            &format!("{owner} itemTypeAccess.{item_type}"),
            object_field(entry, "access"),
            target_params,
            belongs_to,
            is_concrete,
            check_references,
        )?;
        result.insert(
            item_type.clone(),
            ItemTypeAccess {
                inherit_access: object_field(entry, "inheritAccess")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                rules,
            },
        );
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(value: Value) -> CompiledScopes {
        CompiledScopes::compile(&value).expect("compile")
    }

    fn held(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn base_scopes() -> Value {
        serde_json::json!({
            "org:$orgId": {"access": [{"principal": "self", "role": "editor"}]},
            "team:$orgId:$teamId": {
                "access": [
                    {"principal": "self", "role": "editor"},
                    {"principal": "org:$orgId", "role": "viewer"}
                ],
                "belongsTo": "org:$orgId"
            },
            "role:$orgId:admin": {},
            "policy:$orgId": {
                "access": [
                    {"principal": "org:$orgId", "role": "viewer"},
                    {"principal": "role:$orgId:admin", "role": "owner"}
                ]
            },
            "account:$orgId:$accountId": {
                "access": [{"principal": "self", "role": "editor"}],
                "children": [
                    {"name": "internal", "access": [{"principal": "role:$orgId:admin", "role": "editor"}]}
                ]
            },
            "project:$projectId": {
                "belongsTo": "team:$orgId:$teamId",
                "access": [{"principal": "team:$orgId:$teamId", "role": "contributor"}]
            },
            "resource:$resourceId": {"access": [{"principal": "self", "role": "owner"}]},
            "feature:$orgId:$featureId": {},
            "feature:acme:a": {
                "access": [
                    {"principal": "team:acme:eng", "role": "editor"},
                    {"principal": "role:$orgId:admin", "role": "viewer"}
                ]
            }
        })
    }

    fn role(compiled: &CompiledScopes, principals: &[&str], address: &str, parent: Option<&str>) -> Option<KnowledgeRole> {
        compiled.role_on(
            &principals.iter().map(|value| value.to_string()).collect::<Vec<_>>(),
            address,
            ParentAddress::from(parent),
        )
    }

    #[test]
    fn strongest_role_wins_across_principals() {
        let compiled = compile(base_scopes());
        assert_eq!(role(&compiled, &["org:acme"], "policy:acme", None), Some(KnowledgeRole::Viewer));
        assert_eq!(
            role(&compiled, &["org:acme", "role:acme:admin"], "policy:acme", None),
            Some(KnowledgeRole::Owner)
        );
        assert_eq!(role(&compiled, &["org:globex", "role:globex:admin"], "policy:acme", None), None);
        assert_eq!(role(&compiled, &["org:acme"], "org:acme", None), Some(KnowledgeRole::Editor));
        assert_eq!(
            role(&compiled, &["team:acme:eng", "org:acme"], "team:acme:eng", None),
            Some(KnowledgeRole::Editor)
        );
    }

    #[test]
    fn template_child_and_concrete_rules_bind_from_address() {
        let compiled = compile(base_scopes());
        assert_eq!(
            role(&compiled, &["role:acme:admin"], "account:acme:1/internal", Some("account:acme:1")),
            Some(KnowledgeRole::Editor)
        );
        assert_eq!(role(&compiled, &["account:acme:1"], "account:acme:1/internal", Some("account:acme:1")), None);
        assert_eq!(role(&compiled, &["team:acme:eng"], "feature:acme:a", None), Some(KnowledgeRole::Editor));
        assert_eq!(role(&compiled, &["team:acme:eng"], "feature:acme:b", None), None);
        assert_eq!(role(&compiled, &["role:acme:admin"], "feature:acme:a", None), Some(KnowledgeRole::Viewer));
        assert_eq!(role(&compiled, &["role:globex:admin"], "feature:acme:a", None), None);
    }

    #[test]
    fn belongs_to_rules_need_the_parent_address() {
        let compiled = compile(base_scopes());
        assert_eq!(
            role(&compiled, &["team:acme:eng"], "project:p1", Some("team:acme:eng")),
            Some(KnowledgeRole::Contributor)
        );
        assert_eq!(role(&compiled, &["team:acme:sales"], "project:p1", Some("team:acme:eng")), None);
        assert_eq!(role(&compiled, &["team:acme:eng"], "project:p1", None), None);
    }

    #[test]
    fn undeclared_scope_has_no_role() {
        let compiled = compile(base_scopes());
        assert_eq!(role(&compiled, &["org:acme"], "nonsense:x", None), None);
    }

    #[test]
    fn matching_binds_params_one_segment_each() {
        let compiled = compile(base_scopes());
        let matched = compiled.match_address("team:acme:support").expect("match");
        assert_eq!(matched.declaration, "team:$orgId:$teamId");
        assert_eq!(matched.params.get("orgId").map(String::as_str), Some("acme"));
        assert_eq!(matched.params.get("teamId").map(String::as_str), Some("support"));
        assert!(compiled.match_address("resource:user%3A123").is_some());
        assert!(compiled.match_address("org:acme:viewer").is_none());
        assert!(compiled.match_address("team:acme:").is_none());
        assert!(compiled.match_address("team").is_none());
        assert!(compiled.match_address("team:a/b:eng").is_none());
    }

    #[test]
    fn encoded_values_round_trip_and_reject_non_canonical() {
        assert_eq!(encode_scope_value("slack:U1/x#y%"), "slack%3AU1%2Fx%23y%25");
        assert_eq!(
            decode_scope_value("slack%3AU1%2Fx%23y%25").as_deref(),
            Some("slack:U1/x#y%")
        );
        assert_eq!(decode_scope_value("slack:U1"), None);
        let compiled = compile(base_scopes());
        assert!(compiled.match_address("resource:https%3A%2F%2Fx%2Fy%23z").is_some());
        assert!(compiled.match_address("resource:https://x/y#z").is_none());
        assert!(compiled.match_address("resource:a%2fb").is_none());
    }

    #[test]
    fn disjoint_patterns_of_one_type_resolve_uniquely() {
        let compiled = compile(serde_json::json!({
            "role:$orgId:admin": {},
            "role:$orgId:support": {},
            "role:$orgId:sales": {}
        }));
        assert_eq!(compiled.match_address("role:acme:support").expect("match").declaration, "role:$orgId:support");
        assert!(compiled.match_address("role:acme:admin:x").is_none());
        assert!(compiled.match_address("role:acme:unknown").is_none());
    }

    #[test]
    fn overlapping_patterns_are_refused() {
        let error = CompiledScopes::compile(&serde_json::json!({
            "team:$orgId:$teamId": {},
            "team:$a:$b": {}
        }))
        .expect_err("overlap");
        assert!(error.0.contains("team:$orgId:$teamId") && error.0.contains("team:$a:$b"));
    }

    #[test]
    fn run_scopes_must_be_canonical() {
        let compiled = compile(base_scopes());
        let scopes = compiled
            .run_scopes(&held(&["resource:user%3A123", "resource:user%3A123"]))
            .expect("run scopes");
        assert_eq!(scopes, held(&["resource:user%3A123"]));
        assert!(compiled.run_scopes(&held(&["resource:a/b"])).is_err());
        assert!(compiled.run_scopes(&held(&["org:acme:viewer"])).is_err());
        assert!(compiled.run_scopes(&held(&["nonsense"])).is_err());
    }

    #[test]
    fn malformed_declarations_fail_closed() {
        for key in ["Team:$x", "team:", "lit:a/b:$p", "lit:a%2Fb:$p"] {
            assert!(CompiledScopes::compile(&serde_json::json!({ (key): {} })).is_err(), "{key}");
        }
        assert!(CompiledScopes::compile(&serde_json::json!({"role:acme:admin": {}})).is_err());
        assert!(CompiledScopes::compile(&serde_json::json!({
            "team:$teamId": {"access": [{"principal": "orgg:$teamId", "role": "viewer"}]}
        }))
        .is_err());
        assert!(CompiledScopes::compile(&serde_json::json!({
            "org:$orgId": {},
            "team:$teamId": {"access": [{"principal": "org:$orgId", "role": "viewer"}]}
        }))
        .is_err());
        assert!(CompiledScopes::compile(&serde_json::json!({
            "y:$b": {},
            "x:$a:$b": {"access": [{"principal": "y:$b", "role": "viewer"}]}
        }))
        .is_err());
        assert!(CompiledScopes::compile(&serde_json::json!({
            "team:$teamId": {"belongsTo": "org:$orgId"}
        }))
        .is_err());
        assert!(CompiledScopes::compile(&serde_json::json!({"org:$orgId": {"access": "no"}})).is_err());
        assert!(CompiledScopes::compile(&Value::Array(Vec::new())).is_err());
    }

    #[test]
    fn concrete_address_validation() {
        assert!(CompiledScopes::compile(&serde_json::json!({
            "team:$orgId:$teamId": {},
            "team:acme:eng": {"belongsTo": "org:$orgId"}
        }))
        .is_err());
        assert!(CompiledScopes::compile(&serde_json::json!({
            "client:$orgId:$clientId": {},
            "client:acme:a": {"exclusive": true}
        }))
        .is_err());
        let compiled = compile(base_scopes());
        let matched = compiled.match_address("feature:acme:a").expect("concrete");
        assert_eq!(matched.declaration, "feature:$orgId:$featureId");
        assert!(!matched.concrete_rules.is_empty());
        assert!(compiled.match_address("account:acme:1/foo").is_none());
        assert_eq!(
            compiled
                .match_address("account:acme:1/internal")
                .expect("child")
                .declaration,
            "account:$orgId:$accountId/internal"
        );
    }

    #[test]
    fn denials_remove_whole_grants_and_fail_closed() {
        let compiled = compile(serde_json::json!({
            "team:$orgId:$teamId": {
                "access": [
                    {"principal": "self", "role": "editor"},
                    {"principal": "org:$orgId", "role": "viewer"},
                    {"principal": "audience:$orgId:public", "role": "none"}
                ]
            },
            "audience:$orgId:public": {},
            "org:$orgId": {}
        }));
        assert_eq!(role(&compiled, &["org:acme"], "team:acme:eng", None), Some(KnowledgeRole::Viewer));
        assert_eq!(role(&compiled, &["team:acme:eng"], "team:acme:eng", None), Some(KnowledgeRole::Editor));
        assert_eq!(role(&compiled, &["audience:acme:public"], "team:acme:eng", None), None);
        assert_eq!(
            role(&compiled, &["org:acme", "audience:acme:public"], "team:acme:eng", None),
            None
        );
        let denials = compiled.denials_on(&held(&["audience:acme:public"]), "team:acme:eng", ParentAddress::Unknown);
        assert_eq!(denials[0].rule, "audience:$orgId:public");
        assert_eq!(denials[0].principal, "audience:acme:public");
    }

    #[test]
    fn refutes_partial_denials_and_dead_grants() {
        assert!(CompiledScopes::compile(&serde_json::json!({
            "team:$orgId:$teamId": {
                "access": [
                    {"principal": "org:$orgId", "role": "viewer"},
                    {"principal": "team:$orgId:$teamId", "role": "none"}
                ]
            },
            "org:$orgId": {}
        }))
        .expect_err("partial")
        .0
        .contains("would hide only part"));
        assert!(CompiledScopes::compile(&serde_json::json!({
            "team:$orgId:$teamId": {
                "access": [
                    {"principal": "org:$orgId", "role": "viewer"},
                    {"principal": "org:$orgId", "role": "none"}
                ]
            },
            "org:$orgId": {}
        }))
        .expect_err("dead")
        .0
        .contains("can never apply"));
        assert!(CompiledScopes::compile(&serde_json::json!({
            "team:$orgId:$teamId": {"access": [{"principal": "self", "role": "none"}]},
            "org:$orgId": {}
        }))
        .is_err());
        assert!(CompiledScopes::compile(&serde_json::json!({
            "hr:$orgId:cases": {"access": [{"principal": "agent:$agentId", "role": "viewer"}]},
            "agent:$agentId": {}
        }))
        .expect_err("unbound")
        .0
        .contains("can't bind"));
    }

    #[test]
    fn inherited_denials_reach_children_and_concrete_entries() {
        assert!(CompiledScopes::compile(&serde_json::json!({
            "team:$orgId:$teamId": {
                "access": [
                    {"principal": "self", "role": "editor"},
                    {"principal": "audience:$orgId:public", "role": "none"}
                ],
                "children": [{"name": "faq", "access": [{"principal": "audience:$orgId:public", "role": "viewer"}]}]
            },
            "audience:$orgId:public": {}
        }))
        .expect_err("child grant denied")
        .0
        .contains("can never apply"));
        let compiled = compile(serde_json::json!({
            "team:$orgId:$teamId": {
                "access": [{"principal": "audience:$orgId:public", "role": "none"}],
                "children": [{"name": "faq", "access": [{"principal": "self", "role": "editor"}]}]
            },
            "audience:$orgId:public": {}
        }));
        let child = &compiled.declarations["team:$orgId:$teamId/faq"];
        assert_eq!(child.denials[0].declared_on, "team:$orgId:$teamId");
        assert_eq!(child.denials[0].bound, vec!["orgId".to_owned()]);
        assert!(CompiledScopes::compile(&serde_json::json!({
            "team:$orgId:$teamId": {"access": [{"principal": "audience:$orgId:public", "role": "none"}]},
            "team:acme:eng": {
                "access": [
                    {"principal": "audience:acme:public", "role": "none"},
                    {"principal": "org:acme", "role": "viewer"},
                    {"principal": "audience:acme:public", "role": "viewer"}
                ]
            },
            "audience:$orgId:public": {},
            "org:$orgId": {}
        }))
        .expect_err("concrete denied")
        .0
        .contains("can never apply"));
        assert!(CompiledScopes::compile(&serde_json::json!({
            "team:$orgId:$teamId": {"access": [{"principal": "self", "role": "editor"}]},
            "team:acme:eng": {"access": [{"principal": "audience:acme:public", "role": "none"}]},
            "audience:$orgId:public": {}
        }))
        .is_ok());
    }

    #[test]
    fn exclusive_groups_compile_and_validate() {
        let compiled = compile(serde_json::json!({
            "client:$orgId:$clientId": {
                "exclusive": true,
                "access": [{"principal": "self", "role": "editor"}],
                "children": [{"name": "details"}]
            },
            "seat:$agentId:$resourceId": {"exclusive": [{"by": "$agentId"}, {"by": ["$resourceId"]}]},
            "agent:$agentId": {},
            "resource:$resourceId": {}
        }));
        let client = &compiled.declarations["client:$orgId:$clientId"];
        assert_eq!(client.exclusive[0].id, "client:$orgId:$clientId");
        assert_eq!(
            compiled.declarations["client:$orgId:$clientId/details"].exclusive,
            client.exclusive
        );
        let seat = &compiled.declarations["seat:$agentId:$resourceId"];
        assert_eq!(
            seat.exclusive.iter().map(|group| group.id.as_str()).collect::<Vec<_>>(),
            vec!["$agentId", "$resourceId"]
        );
        for exclusive in [Value::Array(Vec::new()), serde_json::json!({"by": []}), serde_json::json!({"by": "clientId"}), serde_json::json!({"by": ["$clientId", "$clientId"]})] {
            assert!(
                CompiledScopes::compile(&serde_json::json!({"client:$orgId:$clientId": {"exclusive": exclusive}}))
                    .is_err()
            );
        }
        assert!(CompiledScopes::compile(&serde_json::json!({
            "client:$orgId:$clientId": {"exclusive": {"by": "$agentId"}},
            "agent:$agentId": {}
        }))
        .expect_err("missing param")
        .0
        .contains("does not have"));
        assert!(CompiledScopes::compile(&serde_json::json!({
            "org:$orgId": {},
            "client:$orgId:$clientId": {"exclusive": true, "access": [{"principal": "org:$orgId", "role": "viewer"}]}
        }))
        .expect_err("wide grant")
        .0
        .contains("would reach every"));
    }

    #[test]
    fn memory_scopes_declare_the_defaults() {
        let declared = memory_scopes(None, KnowledgeRole::Editor);
        let compiled = compile(declared);
        assert_eq!(role(&compiled, &["resource:u1"], "resource:u1", None), Some(KnowledgeRole::Owner));
        assert_eq!(
            role(&compiled, &["thread:t1"], "thread:t1", Some("resource:u1")),
            Some(KnowledgeRole::Owner)
        );
        assert_eq!(role(&compiled, &["org:acme"], "org:acme", None), Some(KnowledgeRole::Editor));
        assert_eq!(role(&compiled, &["resource:u1"], "resource:u2", None), None);
        let append_only = memory_scopes(None, KnowledgeRole::Contributor);
        assert_eq!(append_only["org:$orgId"]["access"][0]["role"], "contributor");
    }

    #[test]
    fn item_type_access_grants_without_denials() {
        let compiled = compile(serde_json::json!({
            "team:$orgId:$teamId": {
                "access": [{"principal": "self", "role": "editor"}],
                "itemTypeAccess": {
                    "refund": {"access": [{"principal": "audience:$orgId:public", "role": "contributor"}]}
                }
            },
            "audience:$orgId:public": {}
        }));
        let item = &compiled.declarations["team:$orgId:$teamId"]
            .item_type_access
            .get("refund")
            .expect("item type");
        assert!(item.inherit_access);
        assert_eq!(item.rules[0].role, KnowledgeRole::Contributor);
        assert!(CompiledScopes::compile(&serde_json::json!({
            "team:$orgId:$teamId": {
                "itemTypeAccess": {"refund": {"access": [{"principal": "self", "role": "none"}]}}
            }
        }))
        .is_err());
    }
    #[test]
    fn identity_scopes_are_only_well_formed_resource_and_thread() {
        assert!(is_identity_agent_scope("resource:u1"));
        assert!(is_identity_agent_scope("thread:t1"));
        assert!(!is_identity_agent_scope("resourcex:y"));
        assert!(!is_identity_agent_scope("org:acme"));
        assert!(!is_identity_agent_scope("resource:"));
        assert!(!is_identity_agent_scope("resource"));
        assert!(!is_identity_agent_scope(":u1"));
        assert!(!is_identity_agent_scope("Resource:u1"));
        assert_eq!(
            without_identity_agent_scopes(&held(&[
                "org:a",
                "resource:u",
                "thread:t",
                "resourcex:y",
                "team:core"
            ])),
            held(&["org:a", "resourcex:y", "team:core"])
        );
    }

    #[test]
    fn page_keys_refs_and_paths_match_the_upstream_rules() {
        assert_eq!(page_key_problem(""), Some("Knowledge page key must not be empty".to_owned()));
        assert!(page_key_problem("a/b").is_some());
        assert!(page_key_problem("a#b").is_some());
        assert!(page_key_problem("a%b").is_some());
        assert!(page_key_problem("a|b").is_none());
        assert!(page_key_separator_problem("a|b").is_some());
        assert!(page_key_separator_problem("ab").is_none());
        assert_eq!(import_key(""), "~");
        assert_eq!(import_key("a/b#c%d:e~f"), "a~2Fb~23c~25d~3Ae~7Ef");
        assert_eq!(page_path("guides//cli/"), vec!["guides".to_owned(), "cli".to_owned()]);
        assert_eq!(
            parse_page_ref("org:acme#policies/refund").map(|(scope, path)| (scope, path.len())),
            Some(("org:acme".to_owned(), 2))
        );
        assert!(parse_page_ref("#key").is_none());
        assert!(parse_page_ref("org:acme#").is_none());
        assert!(parse_page_ref("org:acme#a/b#c").is_none());
        assert_eq!(
            parse_page_ref("org:acme#a/b~23c"),
            Some(("org:acme".to_owned(), held(&["a", "b~23c"])))
        );
        assert!(parse_page_ref("org:acme#a b").is_some());
        assert!(parse_page_ref("org:acme#a/b%2Fc").is_none());
        assert_eq!(
            page_path_problem(&[], 0).as_deref(),
            Some("path must have at least one segment")
        );
        assert_eq!(
            page_path_problem(&[" ".to_owned()], 0).as_deref(),
            Some("path segments must not be empty or blank")
        );
        assert_eq!(
            page_path_problem(&["a\nb".to_owned()], 0).as_deref(),
            Some("path segments must not contain a newline")
        );
        assert_eq!(
            page_path_problem(&["a".repeat(513)], 0).as_deref(),
            Some("path segment keys must be at most 512 characters")
        );
        assert_eq!(
            page_path_problem(&vec!["a".to_owned(); 11], 0).as_deref(),
            Some("path would sit more than 10 levels below the scope")
        );
        assert!(page_path_problem(&vec!["a".to_owned(); 10], 0).is_none());
        assert!(page_path_problem(&vec!["a".to_owned(); 9], 1).is_none());
        assert_eq!(
            page_path_problem(&vec!["~/".repeat(200)], 0).as_deref(),
            Some("path segment keys must be at most 512 characters")
        );
    }

    #[test]
    fn agent_scopes_declarations_compile_and_mint() {
        let compiled = compile(agent_scopes());
        let identity = KnowledgeRunIdentity {
            run_scopes: &held(&["org:acme"]),
            agent_id: Some("alex"),
            resource_id: Some("u1"),
            thread_id: None,
            persona_role: None,
            persona_team_id: None,
        };
        let minted = compiled.mint_agent_scopes(&held(&["org:acme"]), &identity);
        assert!(minted.contains(&"agent:alex".to_owned()));
        assert!(minted.contains(&"agent:alex:org:acme".to_owned()));
        assert!(minted.contains(&"agent:alex:user:u1".to_owned()));
        let identity = KnowledgeRunIdentity {
            run_scopes: &[],
            agent_id: Some("alex"),
            resource_id: None,
            thread_id: None,
            persona_role: Some("reviewer"),
            persona_team_id: Some("core"),
        };
        let minted = compiled.mint_agent_scopes(&[], &identity);
        assert!(minted.contains(&"agent:persona:role:reviewer".to_owned()));
        assert!(minted.contains(&"agent:persona:team:core".to_owned()));
        assert!(!minted.contains(&"agent:alex:org:acme".to_owned()));
        assert!(merge_declarations(&agent_scopes(), &agent_scopes()).is_err());
        let compiled = compile(knowledge_persona_scopes());
        assert!(compiled.declarations.contains_key("agent:$agentId:edit") == false);
        assert!(compiled.declarations.contains_key("agent:persona:role:$role:edit"));
        let value = knowledge_persona_scopes();
        assert_eq!(
            value["agent:$agentId"]["pinnedContext"][0],
            Value::String("agent:$agentId#persona".to_owned())
        );
        assert_eq!(
            value["agent:persona:team:$teamId"]["pages"][0]["key"],
            Value::String("rules".to_owned())
        );
    }
}
pub fn memory_scopes(org: Option<&str>, org_role: KnowledgeRole) -> Value {
    let org = org.unwrap_or("org:$orgId");
    let mut declarations = Map::new();
    declarations.insert(
        "thread:$threadId".to_owned(),
        serde_json::json!({
            "access": [{"principal": "self", "role": "owner"}],
            "belongsTo": "resource:$resourceId",
            "pinnedContextPriority": 2
        }),
    );
    let mut resource = Map::new();
    resource.insert(
        "access".to_owned(),
        serde_json::json!([{"principal": "self", "role": "owner"}]),
    );
    resource.insert("belongsTo".to_owned(), Value::String(org.to_owned()));
    resource.insert("exclusive".to_owned(), serde_json::json!({"by": "$resourceId"}));
    resource.insert("pinnedContextPriority".to_owned(), Value::from(1));
    declarations.insert("resource:$resourceId".to_owned(), Value::Object(resource));
    declarations.insert(
        org.to_owned(),
        serde_json::json!({
            "access": [{"principal": "self", "role": org_role.as_str()}],
            "pinnedContextPriority": 0
        }),
    );
    Value::Object(declarations)
}

pub fn is_identity_agent_scope(scope: &str) -> bool {
    let Some(colon) = scope.find(':') else {
        return false;
    };
    if colon == 0 || colon + 1 == scope.len() {
        return false;
    }
    if !valid_type(&scope[..colon]) {
        return false;
    }
    matches!(&scope[..colon], "resource" | "thread")
}

pub fn without_identity_agent_scopes(scopes: &[String]) -> Vec<String> {
    scopes
        .iter()
        .filter(|scope| !is_identity_agent_scope(scope))
        .cloned()
        .collect()
}

pub const MAX_KNOWLEDGE_PAGE_DEPTH: usize = 10;
pub const MAX_KNOWLEDGE_PAGE_SEGMENT_LENGTH: usize = 512;
pub const MAX_KNOWLEDGE_PIN_LIST_DEPTH: i64 = 3;

pub fn page_key_problem(key: &str) -> Option<String> {
    if key.is_empty() {
        return Some("Knowledge page key must not be empty".to_owned());
    }
    if key.chars().any(|character| matches!(character, '/' | '#' | '%')) {
        return Some(format!(
            "Knowledge page key \"{key}\" must not contain \"/\", \"#\" or \"%\""
        ));
    }
    None
}

pub fn page_key_separator_problem(key: &str) -> Option<String> {
    key.contains('|').then(|| {
        format!(
            "Knowledge page key \"{key}\" must not contain \"|\"; a [[link]] reads the text after \"|\" as its label."
        )
    })
}

pub fn import_key(source_id: &str) -> String {
    if source_id.is_empty() {
        return "~".to_owned();
    }
    let mut key = String::with_capacity(source_id.len());
    for character in source_id.chars() {
        if matches!(character, '/' | '#' | '%' | ':' | '~') {
            key.push('~');
            key.push_str(&format!("{:02X}", character as u32));
        } else {
            key.push(character);
        }
    }
    key
}

pub fn page_path(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn parse_page_ref(reference: &str) -> Option<(String, Vec<String>)> {
    let hash = reference.find('#')?;
    if hash == 0 {
        return None;
    }
    let path = page_path(&reference[hash + 1..]);
    if path.is_empty() || path.iter().any(|key| page_key_problem(key).is_some()) {
        return None;
    }
    Some((reference[..hash].to_owned(), path))
}

pub fn page_path_problem(path: &[String], target_depth: usize) -> Option<String> {
    page_path_problem_with_limit(path, target_depth, MAX_KNOWLEDGE_PAGE_DEPTH)
}

pub fn page_path_problem_with_limit(
    path: &[String],
    target_depth: usize,
    limit: usize,
) -> Option<String> {
    if path.is_empty() {
        return Some("path must have at least one segment".to_owned());
    }
    if path.iter().any(|segment| segment.trim().is_empty()) {
        return Some("path segments must not be empty or blank".to_owned());
    }
    if path.iter().any(|segment| segment.contains('\n')) {
        return Some("path segments must not contain a newline".to_owned());
    }
    if path
        .iter()
        .any(|segment| import_key(segment).chars().count() > MAX_KNOWLEDGE_PAGE_SEGMENT_LENGTH)
    {
        return Some(format!(
            "path segment keys must be at most {MAX_KNOWLEDGE_PAGE_SEGMENT_LENGTH} characters"
        ));
    }
    if target_depth + path.len() > limit {
        return Some(format!(
            "path would sit more than {limit} levels below the scope"
        ));
    }
    None
}

pub fn agent_scopes() -> Value {
    Value::Object(agent_scope_declarations())
}

fn agent_scope_declarations() -> Map<String, Value> {
    let mut declarations = Map::new();
    for (key, exclusive) in [
        ("agent:$agentId", Some(serde_json::json!({"by": "$agentId"}))),
        ("agent:$agentId:org:$orgId", Some(serde_json::json!({"by": "$agentId"}))),
        (
            "agent:$agentId:user:$resourceId",
            Some(serde_json::json!([{"by": "$agentId"}, {"by": "$resourceId"}])),
        ),
        ("agent:persona:role:$role", None),
        ("agent:persona:role:$role:org:$orgId", None),
        (
            "agent:persona:role:$role:user:$resourceId",
            Some(serde_json::json!({"by": "$resourceId"})),
        ),
        ("agent:persona:team:$teamId", None),
    ] {
        let mut declaration = Map::new();
        declaration.insert("mint".to_owned(), Value::String("run-identity".to_owned()));
        declaration.insert("access".to_owned(), Value::Array(Vec::new()));
        if let Some(exclusive) = exclusive {
            declaration.insert("exclusive".to_owned(), exclusive);
        }
        declarations.insert(key.to_owned(), Value::Object(declaration));
    }
    declarations
}

pub fn knowledge_persona_scopes() -> Value {
    let mut scopes = agent_scope_declarations();
    for (key, page, name, edit) in [
        ("agent:$agentId", "persona", "Persona", false),
        ("agent:persona:role:$role", "rules", "Role rules", true),
        ("agent:persona:team:$teamId", "rules", "Team rules", true),
    ] {
        let mut declaration = scopes
            .get(key)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut access = vec![serde_json::json!({"principal": "self", "role": "viewer"})];
        if edit {
            access.push(serde_json::json!({
                "principal": format!("{key}:edit"),
                "role": "editor"
            }));
        }
        declaration.insert("access".to_owned(), Value::Array(access));
        declaration.insert(
            "pages".to_owned(),
            serde_json::json!([{"key": page, "name": name}]),
        );
        declaration.insert(
            "pinnedContext".to_owned(),
            serde_json::json!([format!("{key}#{page}")]),
        );
        scopes.insert(key.to_owned(), Value::Object(declaration));
        if edit {
            scopes.insert(
                format!("{key}:edit"),
                serde_json::json!({"access": []}),
            );
        }
    }
    Value::Object(scopes)
}

pub fn override_declarations(base: &Value, extra: &Value) -> Result<Value, KnowledgeError> {
    let mut merged = base.as_object().cloned().ok_or_else(|| {
        error("Knowledge scopes must be an object mapping scope patterns to declarations.")
    })?;
    let extra = extra.as_object().ok_or_else(|| {
        error("Knowledge scopes must be an object mapping scope patterns to declarations.")
    })?;
    for (key, declaration) in extra {
        merged.insert(key.clone(), declaration.clone());
    }
    Ok(Value::Object(merged))
}

pub fn merge_declarations(base: &Value, extra: &Value) -> Result<Value, KnowledgeError> {
    let mut merged = base.as_object().cloned().ok_or_else(|| {
        error("Knowledge scopes must be an object mapping scope patterns to declarations.")
    })?;
    let extra = extra.as_object().ok_or_else(|| {
        error("Knowledge scopes must be an object mapping scope patterns to declarations.")
    })?;
    for (key, declaration) in extra {
        if merged.contains_key(key) {
            return Err(error(format!(
                "Knowledge scope \"{key}\" is declared more than once."
            )));
        }
        merged.insert(key.clone(), declaration.clone());
    }
    Ok(Value::Object(merged))
}
