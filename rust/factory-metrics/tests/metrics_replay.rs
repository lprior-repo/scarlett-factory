use std::{collections::BTreeMap, error::Error, io};

use factory_metrics::{
    Collector, DEFAULT_INTERVAL_MS, FactoryMetrics, GroupRequest, IntakeSweeps, METRIC_GROUPS,
    MetricsOption, Service, Sink, SweepResult, command_step_label, js_number, keep_intake_source,
    metrics_service, record_intake_event, resolve_metrics_config, workspace_phase_label,
};
use serde_json::Value;

// Captured from the original `@mastra/factory` dist/metrics/*.js; see rust/MAP.md for the
// capture method. `null` encodes NaN (and the non-finite inputs the original tests use).
const FIXTURE: &str = include_str!("fixtures/metrics_replay.json");

type TestResult = Result<(), Box<dyn Error>>;
/// One emitted record as `(name, value, labels)`.
type Record = (String, f64, BTreeMap<String, String>);

fn fail(message: impl Into<String>) -> Box<dyn Error> {
    io::Error::other(message.into()).into()
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a Value, Box<dyn Error>> {
    value
        .get(key)
        .ok_or_else(|| fail(format!("missing field {key}")))
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    field(value, key)?
        .as_str()
        .ok_or_else(|| fail(format!("field {key} is not a string")))
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, Box<dyn Error>> {
    field(value, key)?
        .as_array()
        .ok_or_else(|| fail(format!("field {key} is not an array")))
}

fn number(value: &Value) -> Result<f64, Box<dyn Error>> {
    match value {
        Value::Null => Ok(f64::NAN),
        Value::Number(number) => number
            .as_f64()
            .ok_or_else(|| fail("number out of f64 range")),
        other => Err(fail(format!("expected number, got {other}"))),
    }
}

fn label_map(value: &Value) -> Result<BTreeMap<String, String>, Box<dyn Error>> {
    let object = value
        .as_object()
        .ok_or_else(|| fail("labels must be an object"))?;
    object
        .iter()
        .map(|(key, value)| {
            let value = value
                .as_str()
                .ok_or_else(|| fail(format!("label {key} is not a string")))?;
            Ok((key.clone(), value.to_owned()))
        })
        .collect()
}

fn string_list(value: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    value
        .as_array()
        .ok_or_else(|| fail("expected a string array"))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| fail("expected a string"))
        })
        .collect()
}

fn parse_option(value: &Value) -> Result<MetricsOption, Box<dyn Error>> {
    let Some(object) = value.as_object() else {
        return Ok(MetricsOption::default());
    };
    let groups = match object.get("groups") {
        None | Some(Value::Null) => None,
        Some(Value::String(word)) if word == "all" => Some(GroupRequest::All),
        Some(list) => Some(GroupRequest::Names(string_list(list)?)),
    };
    // Option numbers are coerced the way the original's `Number(...)` does.
    let optional = |key: &str| -> Result<Option<f64>, Box<dyn Error>> {
        object
            .get(key)
            .map(|value| match value {
                Value::String(text) => Ok(js_number(text)),
                other => number(other),
            })
            .transpose()
    };
    Ok(MetricsOption {
        groups,
        interval_ms: optional("intervalMs")?,
        max_records_per_minute: optional("maxRecordsPerMinute")?,
    })
}

fn parse_env(value: &Value) -> Result<BTreeMap<String, String>, Box<dyn Error>> {
    let object = value
        .as_object()
        .ok_or_else(|| fail("env must be an object"))?;
    object
        .iter()
        .map(|(key, value)| {
            let value = value
                .as_str()
                .ok_or_else(|| fail("env value must be a string"))?;
            Ok((key.clone(), value.to_owned()))
        })
        .collect()
}

fn service_of(name: &str) -> Result<Service, Box<dyn Error>> {
    match name {
        "all" => Ok(Service::All),
        "api" => Ok(Service::Api),
        "worker" => Ok(Service::Worker),
        other => Err(fail(format!("unknown service {other}"))),
    }
}

#[test]
fn config_matches_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    for case in array(&fixture, "config")? {
        let name = text(case, "name")?;
        let option = parse_option(field(case, "option")?)?;
        let env = parse_env(field(case, "env")?)?;
        let resolved = resolve_metrics_config(&option, &env);
        let result = field(case, "result")?;
        if result.is_null() {
            if resolved.is_some() {
                return Err(fail(format!("{name}: expected metrics off")));
            }
            continue;
        }
        let Some(config) = resolved else {
            return Err(fail(format!("{name}: expected metrics on")));
        };
        let groups: Vec<String> = config.groups.iter().cloned().collect();
        if groups != string_list(field(result, "groups")?)? {
            return Err(fail(format!("{name}: groups {groups:?}")));
        }
        if config.interval_ms != number(field(result, "intervalMs")?)? {
            return Err(fail(format!("{name}: intervalMs {}", config.interval_ms)));
        }
        if config.max_per_minute != number(field(result, "maxPerMinute")?)? {
            return Err(fail(format!(
                "{name}: maxPerMinute {}",
                config.max_per_minute
            )));
        }
        if config.unknown_groups != string_list(field(result, "unknownGroups")?)? {
            return Err(fail(format!(
                "{name}: unknownGroups {:?}",
                config.unknown_groups
            )));
        }
    }
    Ok(())
}

#[test]
fn defaults_and_service_match_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    if DEFAULT_INTERVAL_MS != 60_000.0 {
        return Err(fail("default interval drifted"));
    }
    for case in array(&fixture, "service")? {
        let env = parse_env(field(case, "env")?)?;
        let expected = service_of(text(case, "result")?)?;
        if metrics_service(&env) != expected {
            return Err(fail(format!("service for {env:?}")));
        }
    }
    let groups: Vec<&str> = array(&fixture, "groups")?
        .iter()
        .map(|group| group.as_str().ok_or_else(|| fail("group must be a string")))
        .collect::<Result<_, _>>()?;
    if groups != METRIC_GROUPS {
        return Err(fail(format!("groups order {groups:?}")));
    }
    Ok(())
}

#[test]
fn sandbox_labels_match_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let labels_fixture = field(&fixture, "sandboxLabels")?;
    for case in array(labels_fixture, "workspace")? {
        let phase = text(case, "phase")?;
        let expected = field(case, "label")?.as_str();
        if workspace_phase_label(phase) != expected {
            return Err(fail(format!("workspace label for {phase}")));
        }
    }
    for case in array(labels_fixture, "command")? {
        let phase = text(case, "phase")?;
        if command_step_label(phase) != text(case, "step")? {
            return Err(fail(format!("command step for {phase}")));
        }
    }
    Ok(())
}

/// Park-Miller generator seeded with 1, the reservoir sampler's draws in the capture.
fn park_miller(seed: u64) -> Box<dyn FnMut() -> f64> {
    let mut state = seed;
    Box::new(move || {
        state = state * 16_807 % 2_147_483_647;
        state as f64 / 2_147_483_647.0
    })
}

/// Collector that emits a fixed record list each tick (the original's test collectors).
struct Fixed(Vec<Record>);

impl Collector for Fixed {
    fn collect(&mut self, _now_ms: f64, sink: &mut Sink<'_>) -> Result<(), String> {
        for (name, value, labels) in &self.0 {
            sink.emit(name, *value, labels);
        }
        Ok(())
    }
}

fn fixed_collectors(case: &Value) -> Result<Vec<Fixed>, Box<dyn Error>> {
    array(case, "collectors")?
        .iter()
        .filter_map(|collector| collector.as_array())
        .map(|records| {
            records
                .iter()
                .map(|record| {
                    let items = record
                        .as_array()
                        .ok_or_else(|| fail("record must be an array"))?;
                    let [name, value, labels] = items.as_slice() else {
                        return Err(fail("record must be [name, value, labels]"));
                    };
                    let name = name.as_str().ok_or_else(|| fail("record name"))?;
                    Ok((name.to_owned(), number(value)?, label_map(labels)?))
                })
                .collect::<Result<Vec<_>, Box<dyn Error>>>()
                .map(Fixed)
        })
        .collect()
}

fn emitted_key(record: &factory_metrics::Emitted) -> Record {
    (record.name.clone(), record.value, record.labels.clone())
}

fn expected_tick(tick: &Value) -> Result<Vec<Record>, Box<dyn Error>> {
    tick.as_array()
        .ok_or_else(|| fail("tick must be an array"))?
        .iter()
        .map(|record| {
            Ok((
                text(record, "name")?.to_owned(),
                number(field(record, "value")?)?,
                label_map(field(record, "labels")?)?,
            ))
        })
        .collect()
}

#[test]
fn aggregation_matches_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    for case in array(&fixture, "aggregation")? {
        let name = text(case, "name")?;
        let config = field(case, "config")?;
        let option = parse_option(field(config, "option")?)?;
        let env = parse_env(field(config, "env")?)?;
        let service = service_of(text(config, "service")?)?;
        let mut metrics = FactoryMetrics::new(
            resolve_metrics_config(&option, &env),
            service,
            park_miller(1),
        );
        let mut statics = fixed_collectors(config)?;
        let uses_intake = array(config, "collectors")?
            .iter()
            .any(|collector| collector.as_str() == Some("intakeCollector"));
        let mut intake = IntakeSweeps::new();
        let mut now = case.get("clockStart").map_or(Ok(0.0), number)?;
        let ticks = array(case, "ticks")?;
        let mut tick_index = 0usize;

        for step in array(case, "steps")? {
            match text(step, "op")? {
                "count" => {
                    let value = step.get("value").map_or(Ok(1.0), number)?;
                    let labels = step.get("labels").map_or(Ok(BTreeMap::new()), label_map)?;
                    metrics.count(text(step, "group")?, text(step, "name")?, &labels, value);
                }
                "keep" => {
                    let labels = step.get("labels").map_or(Ok(BTreeMap::new()), label_map)?;
                    metrics.keep_counter(text(step, "group")?, text(step, "name")?, &labels);
                }
                "observe" => {
                    let labels = step.get("labels").map_or(Ok(BTreeMap::new()), label_map)?;
                    metrics.observe(
                        text(step, "group")?,
                        text(step, "name")?,
                        number(field(step, "value")?)?,
                        &labels,
                    );
                }
                "clock" => now += number(field(step, "ms")?)?,
                "call" => {
                    let source = text(step, "source")?;
                    match text(step, "fn")? {
                        "keepIntakeSource" => keep_intake_source(&mut metrics, source),
                        "recordIntakeEvent" => {
                            record_intake_event(&mut metrics, source, text(step, "outcome")?);
                        }
                        "recordSweepWorkerStarted" => intake.record_sweep_worker_started(
                            &mut metrics,
                            source,
                            text(step, "kind")?,
                            now,
                        ),
                        "recordReconcileSweep" => {
                            let result = field(step, "result")?;
                            let outcome = SweepResult {
                                ok: field(result, "ok")?
                                    .as_bool()
                                    .ok_or_else(|| fail("ok must be a bool"))?,
                                replayed: number(field(result, "replayed")?)?,
                            };
                            intake.record_reconcile_sweep(
                                &mut metrics,
                                source,
                                text(step, "kind")?,
                                outcome,
                                now,
                            );
                        }
                        other => return Err(fail(format!("{name}: unknown call {other}"))),
                    }
                }
                "tick" => {
                    let expected_records = expected_tick(
                        ticks
                            .get(tick_index)
                            .ok_or_else(|| fail(format!("{name}: missing expected tick")))?,
                    )?;
                    let mut refs: Vec<&mut dyn Collector> = Vec::new();
                    if uses_intake {
                        refs.push(&mut intake);
                    }
                    for fixed in &mut statics {
                        refs.push(fixed);
                    }
                    let report = metrics.tick(now, &mut refs);
                    let actual: Vec<_> = report.emitted.iter().map(emitted_key).collect();
                    if actual != expected_records {
                        return Err(fail(format!(
                            "{name}: tick {tick_index} emitted {actual:?}, expected {expected_records:?}"
                        )));
                    }
                    tick_index += 1;
                }
                other => return Err(fail(format!("{name}: unknown op {other}"))),
            }
        }
        if tick_index != ticks.len() {
            return Err(fail(format!(
                "{name}: ran {tick_index} ticks, expected {}",
                ticks.len()
            )));
        }
    }
    Ok(())
}
