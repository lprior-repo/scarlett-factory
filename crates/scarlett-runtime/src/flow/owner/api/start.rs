use std::rc::Rc;

use super::{
    ENGINE_VERSION, Event, PgPool, Postgres, PreparedCalculation, Transaction, Uuid, Value,
    checked_definition, definition, encode, invalid, limits, max_executions_u32, results, store,
    valid_name,
};
use scarlett_flow::CheckedGraph;

pub async fn start_yaml(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    context: Value,
) -> Result<Uuid, sqlx::Error> {
    if !valid_name(project) || !valid_name(key) {
        return Err(invalid("invalid flow start"));
    }
    let (graph, input) = prepare_start(source, context)?;
    store::runs::start_compiled(
        pool,
        project,
        key,
        source,
        &graph,
        ENGINE_VERSION,
        &input,
        None,
    )
    .await
}

pub async fn start_calculation(
    pool: &PgPool,
    project: &str,
    key: &str,
    prepared: PreparedCalculation,
) -> Result<Uuid, sqlx::Error> {
    if !valid_name(project) || !valid_name(key) {
        return Err(invalid("invalid flow start"));
    }
    store::runs::start_compiled(
        pool,
        project,
        key,
        &prepared.source,
        &prepared.graph,
        ENGINE_VERSION,
        &prepared.input,
        None,
    )
    .await
}

pub async fn start_yaml_with_id(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    context: Value,
    parent: Option<Uuid>,
    requested: Option<store::runs::Requested>,
) -> Result<Uuid, sqlx::Error> {
    if !valid_name(project) || !valid_name(key) {
        return Err(invalid("invalid flow start"));
    }
    let (graph, input) = prepare_start(source, context)?;
    store::runs::start_compiled_with_id(
        pool,
        project,
        key,
        source,
        &graph,
        ENGINE_VERSION,
        &input,
        parent,
        requested,
    )
    .await
}

fn prepare_yaml(
    project: &str,
    key: &str,
    source: &str,
    context: Value,
) -> Result<(Vec<u8>, String), store::runs::StartError> {
    use store::runs::StartError;
    if !valid_name(project) || !valid_name(key) {
        return Err(StartError::InvalidArguments);
    }
    if !results::safe(&context) {
        return Err(StartError::Context(std::borrow::Cow::Borrowed(
            "invalid flow start",
        )));
    }
    let checked = checked_definition(source)
        .map_err(|error| StartError::Source(error.definition_message()))?;
    let context = scarlett_flow::yaml::inputs::resolve(checked.graph(), context)
        .map_err(|message| StartError::Context(message.into()))?;
    let max_executions = max_executions_u32().map_err(|_| StartError::ContextTooLarge)?;
    assert!(max_executions > 0);
    let input = encode(&Event::Started {
        context: Rc::new(context),
        entry: None,
        execution: 0,
        max_executions,
    })
    .map_err(|_| StartError::ContextTooLarge)?;
    assert!(input.len() <= limits::MAX_PAYLOAD_BYTES);
    assert!(input.len() > 0);
    let mut graph = Vec::new();
    serde_json::to_writer(&mut graph, checked.graph())
        .map_err(|_| StartError::Source("invalid flow graph"))?;
    if graph.len() > limits::MAX_WORKFLOW_BYTES {
        return Err(StartError::Source("flow graph exceeds limit"));
    }
    assert!(graph.len() <= limits::MAX_WORKFLOW_BYTES);
    assert!(graph.len() > 0);
    Ok((graph, input))
}

pub async fn begin_yaml(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    context: Value,
    requested: Option<store::runs::Requested>,
) -> Result<store::runs::Begun, store::runs::StartError> {
    let (graph, input) = prepare_yaml(project, key, source, context)?;
    store::runs::begin_compiled(
        pool,
        project,
        key,
        source,
        &graph,
        ENGINE_VERSION,
        &input,
        None,
        requested,
    )
    .await
}

pub async fn begin_yaml_in(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    key: &str,
    source: &str,
    context: Value,
    requested: Option<store::runs::Requested>,
) -> Result<store::runs::BegunIn, store::runs::StartError> {
    let (graph, input) = prepare_yaml(project, key, source, context)?;
    store::runs::begin_compiled_in(
        tx,
        project,
        key,
        source,
        &graph,
        ENGINE_VERSION,
        &input,
        None,
        requested,
    )
    .await
}

pub async fn begin_yaml_with_id(
    pool: &PgPool,
    project: &str,
    key: &str,
    source: &str,
    context: Value,
    requested: store::runs::Requested,
) -> Result<store::runs::Begun, store::runs::StartError> {
    let (graph, input) = prepare_yaml(project, key, source, context)?;
    store::runs::begin_compiled_with_id(
        pool,
        project,
        key,
        source,
        &graph,
        ENGINE_VERSION,
        &input,
        None,
        Some(requested),
    )
    .await
}

fn prepare_start(source: &str, context: Value) -> Result<(Vec<u8>, String), sqlx::Error> {
    if !results::safe(&context) {
        return Err(invalid("invalid flow start"));
    }
    let checked = definition(source)?;
    let context = scarlett_flow::yaml::inputs::resolve(checked.graph(), context)
        .map_err(|message| invalid(&message))?;
    encode_start(checked, context)
}

pub(super) fn encode_start(
    checked: CheckedGraph,
    context: Value,
) -> Result<(Vec<u8>, String), sqlx::Error> {
    let max_executions = max_executions_u32()?;
    assert!(max_executions > 0);
    let input = encode(&Event::Started {
        context: Rc::new(context),
        entry: None,
        execution: 0,
        max_executions,
    })?;
    assert!(input.len() <= limits::MAX_PAYLOAD_BYTES);
    assert!(input.len() > 0);
    let graph = serde_json::to_vec(checked.graph()).map_err(|_| invalid("invalid flow graph"))?;
    if graph.len() > limits::MAX_WORKFLOW_BYTES {
        return Err(invalid("flow graph exceeds limit"));
    }
    assert!(graph.len() <= limits::MAX_WORKFLOW_BYTES);
    assert!(graph.len() > 0);
    Ok((graph, input))
}
