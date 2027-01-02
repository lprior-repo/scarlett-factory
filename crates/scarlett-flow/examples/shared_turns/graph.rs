use super::*;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireGraph {
    nodes: Vec<WireNode>,
    scopes: Vec<WireScope>,
    entry: Vec<u32>,
    #[serde(default)]
    finish: Option<u32>,
    #[serde(default)]
    completion: Option<WireCompletion>,
    #[serde(default)]
    exprs: serde_json::Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
enum WireCompletion {
    TerminalNode(u32),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireNode {
    id: u32,
    name: String,
    scope: u32,
    step: WireStep,
    join: WireJoin,
    precondition: Value,
    routing: WireRouting,
    budget: WireBudget,
    retry: WireRetry,
    run_on_cancel: bool,
    tolerates_failure: bool,
    #[serde(default)]
    cancel_group: Option<u32>,
    splice_policy: WirePermission,
    expand: Option<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireScope {
    id: u32,
    env: Value,
    runtime: Value,
    workspace: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireStep {
    kind: String,
    config: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
enum WireJoin {
    All,
    Any,
    Quorum { n: u32 },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireRouting {
    groups: Vec<WireGroup>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireGroup {
    policy: Value,
    arms: Vec<WireArm>,
    fallthrough: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireArm {
    id: u32,
    to: u32,
    guard: Value,
    map: Value,
    rank: Option<Value>,
    back: bool,
    weight: u32,
    transition: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireCandidate {
    edge: u32,
    #[serde(default)]
    when: Option<Value>,
    #[serde(default)]
    rank: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireTier {
    candidates: Vec<WireCandidate>,
    pick: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireBudget {
    max_firings: u32,
    timeout: WireDuration,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireDuration {
    secs: u64,
    nanos: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireRetry {
    max_attempts: u32,
    backoff: WireBackoff,
    retry_on: WireRetryOn,
    on_exhaustion: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireBackoff {
    initial: WireDuration,
    factor: f64,
    max: WireDuration,
    jitter: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireRetryOn {
    statuses: Vec<String>,
    failure_classes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireExpand {
    #[serde(rename = "ForEach")]
    for_each: WireForEach,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireForEach {
    items: Value,
    target: WireExpandTarget,
    #[serde(default)]
    max_parallel: Option<Value>,
    #[serde(default)]
    fail_fast: bool,
    #[serde(default)]
    until: Option<u32>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireExpandTarget {
    Named(String),
    Subgraph {
        #[serde(rename = "Subgraph")]
        subgraph: WireSubgraph,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSubgraph {
    entry: u32,
    exit: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
enum WirePermission {
    Deny,
    Append,
    ReplaceOwn,
    ReplacePending,
}

fn fail<T>(message: impl Into<String>) -> Res<T> {
    Err(message.into())
}

fn duration(value: &WireDuration) -> Res<u64> {
    if value.nanos >= 1_000_000_000 {
        return fail("invalid duration");
    }
    value
        .secs
        .checked_mul(1000)
        .and_then(|v| v.checked_add(u64::from(value.nanos / 1_000_000)))
        .ok_or_else(|| "duration overflow".to_owned())
}

fn rule(policy: &str) -> Res<Rule> {
    match policy {
        "First" | "FirstMatch" | "WeightedFirst" | "wfirst" => Ok(Rule::First),
        "HighestWeight" | "HighestWeightThenLexical" | "MatchWeight" | "weight" => {
            Ok(Rule::HighestWeight)
        }
        "LowestRank" | "LowestRankThenArmOrder" | "MatchRank" | "FallbackRank" | "ntier" => {
            Ok(Rule::LowestRank)
        }
        "WeightedRandom" | "Weight" => Ok(Rule::WeightedRandom),
        _ => fail(format!("unsupported routing policy {policy}")),
    }
}

fn permission(value: WirePermission) -> Permission {
    match value {
        WirePermission::Deny => Permission::Deny,
        WirePermission::Append => Permission::Append,
        WirePermission::ReplaceOwn => Permission::ReplaceOwn,
        WirePermission::ReplacePending => Permission::ReplacePending,
    }
}

fn validate_scope(scope: &WireScope) -> Res<()> {
    let env = scope
        .env
        .as_object()
        .ok_or_else(|| "scope env must be an object".to_owned())?;
    if !env.is_empty() {
        return fail("unsupported scope env");
    }
    let runtime = scope
        .runtime
        .as_object()
        .ok_or_else(|| "scope runtime must be an object".to_owned())?;
    if runtime.len() != 2
        || runtime.get("target").and_then(Value::as_str) != Some("HostProcess")
        || !runtime
            .get("requirements")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
    {
        return fail("unsupported scope runtime");
    }
    Ok(())
}

fn expr_table(value: &Value) -> Res<Vec<Value>> {
    let values = value
        .as_array()
        .or_else(|| value.get("exprs").and_then(Value::as_array))
        .ok_or_else(|| "invalid expression table".to_owned())?;
    Ok(values.iter().map(Value::to_owned).collect())
}

fn expression(value: &Value, table: &[Value]) -> Res<Option<String>> {
    if value.is_null() || value.as_str() == Some("Always") {
        return Ok(None);
    }
    if value.get("Always").is_some() {
        if value.as_object().is_some_and(|object| object.len() == 1)
            && value.get("Always").is_some_and(Value::is_null)
        {
            return Ok(None);
        }
        return fail("invalid Always expression");
    }
    let reference = value.get("Expr").unwrap_or(value);
    if reference.as_str() == Some("Always") {
        return Ok(None);
    }
    Ok(Some(indexed::expression(table, reference)?))
}

pub(super) fn policy(
    value: &Value,
    table: &[Value],
    arms: &BTreeMap<u32, EdgeId>,
    ordered: &[EdgeId],
    edges_data: &mut [Edge],
) -> Res<Vec<Tier>> {
    if let Some(name) = value.as_str() {
        return Ok(vec![Tier {
            rule: rule(name)?,
            edges: ordered.to_vec(),
        }]);
    }
    let tiered = value
        .get("Tiered")
        .and_then(Value::as_array)
        .ok_or_else(|| "invalid routing policy".to_owned())?;
    let mut tiers = Vec::with_capacity(tiered.len());
    let mut reused = BTreeSet::new();
    for raw in tiered {
        let tier: WireTier = serde_json::from_str(&raw.to_string()).map_err(|e| e.to_string())?;
        let mut edges = Vec::with_capacity(tier.candidates.len());
        for candidate in tier.candidates {
            let edge = *arms
                .get(&candidate.edge)
                .ok_or_else(|| "unknown tier edge".to_owned())?;
            let when = expression(candidate.when.as_ref().unwrap_or(&Value::Null), table)?;
            let rank = candidate
                .rank
                .as_ref()
                .map(|value| expression(value, table))
                .transpose()?
                .flatten();
            if reused.contains(&edge) {
                let target = edges_data
                    .get(edge.as_usize())
                    .ok_or_else(|| "tier edge out of range".to_owned())?;
                if target.when != when || target.rank != rank {
                    return fail("conflicting tier conditions for edge");
                }
            } else {
                let target = edges_data
                    .get_mut(edge.as_usize())
                    .ok_or_else(|| "tier edge out of range".to_owned())?;
                target.when = when;
                target.rank = rank;
                reused.insert(edge);
            }
            edges.push(edge);
        }
        tiers.push(Tier {
            rule: rule(&tier.pick)?,
            edges,
        });
    }
    Ok(tiers)
}

pub(super) fn load(case: &Value) -> Res<(Graph, Translator)> {
    let input = case
        .get("input")
        .ok_or_else(|| "missing input".to_owned())?;
    let raw = input
        .get("graph")
        .ok_or_else(|| "missing graph".to_owned())?;
    let wire: WireGraph = serde_json::from_str(&raw.to_string()).map_err(|e| e.to_string())?;
    let exprs = expr_table(&wire.exprs)?;
    if wire.nodes.iter().enumerate().any(|(i, n)| n.id != i as u32) {
        return fail("node identifiers are not dense");
    }
    if wire.scopes.is_empty() {
        return fail("graph has no scopes");
    }
    for scope in &wire.scopes {
        validate_scope(scope)?;
    }
    let node_count = wire.nodes.len();
    let mut nodes = Vec::with_capacity(node_count);
    let mut edges = Vec::new();
    let mut translated = Vec::new();
    let mut wire_ids = BTreeSet::new();
    for (index, node) in wire.nodes.into_iter().enumerate() {
        let scope = wire
            .scopes
            .get(node.scope as usize)
            .ok_or_else(|| "node scope out of range".to_owned())?;
        let scope_id = ScopeId::new(node.scope);
        if scope.workspace.is_empty() {
            return fail("empty scope name");
        }
        let mut groups = Vec::new();
        for group in node.routing.groups {
            let mut arms = Vec::with_capacity(group.arms.len());
            let mut group_edges = BTreeMap::new();
            for arm in group.arms {
                if arm.to as usize >= node_count || !wire_ids.insert(arm.id) {
                    return fail("invalid or duplicate edge identifier");
                }
                let edge_id = EdgeId::new(edges.len() as u32);
                let transition = match arm.transition.as_str() {
                    "Continue" => false,
                    "Restart" => true,
                    _ => return fail("unsupported transition"),
                };
                let when = expression(&arm.guard, &exprs)?;
                edges.push(Edge {
                    id: edge_id,
                    from: NodeId::new(index as u32),
                    to: NodeId::new(arm.to),
                    when,
                    map: expression(&arm.map, &exprs)?,
                    back: arm.back,
                    restart: transition,
                    weight: arm.weight,
                    rank: match arm.rank {
                        None => None,
                        Some(value) => expression(&value, &exprs)?,
                    },
                });
                translated.push(arm.id);
                group_edges.insert(arm.id, edge_id);
                arms.push(edge_id);
            }
            let fallthrough_error = match group.fallthrough.as_str() {
                "NoEmit" => false,
                "Error" => true,
                _ => return fail("unsupported fallthrough"),
            };
            groups.push(Group {
                tiers: policy(&group.policy, &exprs, &group_edges, &arms, &mut edges)?,
                fallthrough_error,
            });
        }
        let join = match node.join {
            WireJoin::All => Join::All,
            WireJoin::Any => Join::Any,
            WireJoin::Quorum { n } if n > 0 => Join::Quorum(n),
            WireJoin::Quorum { .. } => return fail("invalid quorum threshold"),
        };
        let initial_ms = duration(&node.retry.backoff.initial)?;
        let max_ms = duration(&node.retry.backoff.max)?;
        if node.retry.backoff.factor < 0.0
            || node.retry.backoff.factor > u32::MAX as f64
            || node.retry.backoff.factor.fract() != 0.0
        {
            return fail("invalid retry factor");
        }
        if node.retry.on_exhaustion != "Fail" && node.retry.on_exhaustion != "AcceptPartial" {
            return fail("unsupported retry exhaustion");
        }
        let statuses = &node.retry.retry_on.statuses;
        let mut on_failure = false;
        let mut on_timeout = false;
        for status in statuses {
            match status.as_str() {
                "failure" if !on_failure => on_failure = true,
                "timed_out" if !on_timeout => on_timeout = true,
                "failure" | "timed_out" => return fail("duplicate retry status"),
                _ => return fail("unsupported retry status set"),
            }
        }
        let timeout_ms = duration(&node.budget.timeout)?;
        let fanout = node.expand.as_ref().map_or(Ok(None), |raw| {
            let expand: WireExpand =
                serde_json::from_str(&raw.to_string()).map_err(|e| e.to_string())?;
            let details = expand.for_each;
            let (target_name, until) = match &details.target {
                WireExpandTarget::Named(name) => (name.as_str(), details.until.map(NodeId::new)),
                WireExpandTarget::Subgraph { subgraph } => {
                    if details.until.is_some()
                        || subgraph.entry != index as u32
                        || subgraph.exit as usize >= node_count
                    {
                        return fail("invalid subgraph boundary");
                    }
                    ("Region", Some(NodeId::new(subgraph.exit)))
                }
            };
            match target_name {
                "Node" if until.is_none() => {}
                "Region" if until.is_some() => {}
                _ => return fail("unsupported expansion target"),
            }
            Ok(Some(Fanout {
                items: indexed::expression(&exprs, &details.items)?,
                until,
                max_parallel: match details.max_parallel {
                    None => u32::MAX,
                    Some(value) if value.is_null() => u32::MAX,
                    Some(value) => {
                        let number = value.as_u64().ok_or_else(|| {
                            "max_parallel must be an unsigned integer or null".to_owned()
                        })?;
                        if number == 0 || number > u32::MAX as u64 {
                            return fail("invalid max_parallel");
                        }
                        number as u32
                    }
                },
                fail_fast: details.fail_fast,
            }))
        })?;
        nodes.push(Node {
            budget_explicit: true,
            name: node.name,
            scope: scope_id,
            kind: node.step.kind,
            config: std::rc::Rc::new(indexed::config(&exprs, &node.step.config)?),
            join,
            condition: expression(&node.precondition, &exprs)?,
            max_firings: node.budget.max_firings,
            timeout_ms: Some(timeout_ms),
            stall_ms: None,
            run_stall_ms: None,
            retry: Retry {
                attempts: node.retry.max_attempts,
                initial_ms,
                factor: node.retry.backoff.factor as u32,
                max_ms,
                classes: node.retry.retry_on.failure_classes,
                accept_partial: node.retry.on_exhaustion == "AcceptPartial",
                on_failure,
                on_timeout,
                jitter: node.retry.backoff.jitter,
            },
            groups,
            fanout,
            run_on_cancel: node.run_on_cancel,
            tolerates_failure: node.tolerates_failure,
            fresh_workspace: false,
            cancel_group: node.cancel_group.map(|id| id.to_string()),
            splice: permission(node.splice_policy),
        });
    }
    let entries = wire
        .entry
        .into_iter()
        .map(|id| {
            if id as usize >= nodes.len() {
                Err("entry out of range".to_owned())
            } else {
                Ok(NodeId::new(id))
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut scopes = Vec::new();
    for (index, scope) in wire.scopes.into_iter().enumerate() {
        if scope.id != index as u32 {
            return fail("scope identifiers are not dense");
        }
        if scope.workspace.is_empty() {
            return fail("empty scope name");
        }
        scopes.push(Scope {
            name: format!("{}:{}", scope.workspace, scope.id),
            parent: (index > 0).then(|| ScopeId::new(0)),
        });
    }
    let finish = wire
        .finish
        .or_else(|| match wire.completion {
            Some(WireCompletion::TerminalNode(id)) => Some(id),
            None => None,
        })
        .map(|id| {
            if id as usize >= nodes.len() {
                Err("finish out of range".to_owned())
            } else {
                Ok(NodeId::new(id))
            }
        })
        .transpose()?;
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes,
        entries,
        finish,
    };
    let wire_edge_count = translated.iter().copied().max().map_or(Ok(0), |id| {
        id.checked_add(1)
            .ok_or_else(|| "wire edge identifier overflow".to_owned())
    })?;
    let mut virtuals = vec![u32::MAX; graph.nodes.len()];
    for (ordinal, entry) in graph.entries.iter().copied().enumerate() {
        if virtuals[entry.as_usize()] != u32::MAX {
            return fail("duplicate graph entry");
        }
        let ordinal =
            u32::try_from(ordinal).map_err(|_| "entry edge identifier overflow".to_owned())?;
        let label = wire_edge_count
            .checked_add(ordinal)
            .ok_or_else(|| "entry edge identifier overflow".to_owned())?;
        if label == u32::MAX || wire_ids.contains(&label) {
            return fail("entry edge identifier collision");
        }
        virtuals[entry.as_usize()] = label;
    }
    let translator = Translator {
        edges: translated,
        fan: false,
        virtuals,
        exprs,
    };
    Ok((graph, translator))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiered(value: Value, arms: BTreeMap<u32, EdgeId>, mut edges: Vec<Edge>) -> Res<Vec<Tier>> {
        let ordered = arms.values().copied().collect::<Vec<_>>();
        policy(&value, &[], &arms, &ordered, &mut edges)
    }

    #[test]
    fn tiered_policy_preserves_candidates_and_falls_back() {
        let mut arms = BTreeMap::new();
        arms.insert(7, EdgeId::new(0));
        arms.insert(3, EdgeId::new(1));
        let edges = vec![Edge::default(), Edge::default()];
        let tiers = tiered(
            serde_json::json!({"Tiered": [
                {"candidates": [{"edge": 7, "when": null}], "pick": "FirstMatch"},
                {"candidates": [{"edge": 3, "when": null}], "pick": "LowestRank"}
            ]}),
            arms,
            edges,
        )
        .expect("valid tiered policy");
        assert_eq!(tiers[0].edges, vec![EdgeId::new(0)]);
        assert_eq!(tiers[1].edges, vec![EdgeId::new(1)]);
    }

    #[test]
    fn tiered_policy_accepts_null_rank_as_unranked() {
        let mut arms = BTreeMap::new();
        arms.insert(9, EdgeId::new(0));
        let edges = vec![Edge::default()];
        let tiers = tiered(
            serde_json::json!({"Tiered": [{
                "candidates": [{"edge": 9, "when": null, "rank": null}],
                "pick": "LowestRank"
            }]}),
            arms,
            edges,
        )
        .expect("valid null rank");
        assert_eq!(tiers[0].edges, vec![EdgeId::new(0)]);
    }

    #[test]
    fn tiered_policy_rejects_missing_candidate_id() {
        let mut arms = BTreeMap::new();
        arms.insert(4, EdgeId::new(0));
        let error = tiered(
            serde_json::json!({"Tiered": [{
                "candidates": [{"edge": 8, "when": null}],
                "pick": "FirstMatch"
            }]}),
            arms,
            vec![Edge::default()],
        )
        .expect_err("unknown candidate must be rejected");
        assert_eq!(error, "unknown tier edge");
    }
}
