use std::{
    collections::{BTreeMap, VecDeque},
    error::Error,
    io,
};

use scarlett_runtime::metrics::{
    Collector, CpuLimitInput, CpuSnapshot, CpuUsageDelta, EventLoopSnapshot, FactoryMetrics,
    GroupRequest, MemorySnapshot, MetricsOption, ProcessBaseline, ProcessCollector,
    ProcessSnapshot, ProcessSource, Service, cpu_limit_cores, resolve_metrics_config,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/process_replay.json");

type TestResult = Result<(), Box<dyn Error>>;
type Record = (String, f64, BTreeMap<String, String>);

fn fail(message: impl Into<String>) -> Box<dyn Error> {
    io::Error::other(message.into()).into()
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a Value, Box<dyn Error>> {
    value.get(key).ok_or_else(|| fail(format!("missing {key}")))
}

fn number(value: &Value) -> Result<f64, Box<dyn Error>> {
    value.as_f64().ok_or_else(|| fail("expected number"))
}

fn text(value: &Value) -> Result<&str, Box<dyn Error>> {
    value.as_str().ok_or_else(|| fail("expected string"))
}

fn parse_cpu(value: &Value) -> Result<CpuSnapshot, Box<dyn Error>> {
    Ok(CpuSnapshot::new(
        number(field(value, "user_us")?)?,
        number(field(value, "system_us")?)?,
    ))
}

fn parse_cpu_delta(value: &Value) -> Result<CpuUsageDelta, Box<dyn Error>> {
    Ok(CpuUsageDelta::new(
        number(field(value, "user_us")?)?,
        number(field(value, "system_us")?)?,
    ))
}

fn parse_sample(value: &Value) -> Result<ProcessSnapshot, Box<dyn Error>> {
    let cpu_delta = parse_cpu_delta(field(value, "cpu_delta")?)?;
    let cpu_baseline = parse_cpu(field(value, "cpu")?)?;
    let memory = field(value, "memory")?;
    let event_loop = field(value, "event_loop")?;
    Ok(ProcessSnapshot::new(
        number(field(value, "at_ms")?)?,
        cpu_delta,
        cpu_baseline,
        number(field(value, "uptime_seconds")?)?,
        MemorySnapshot::new(
            number(field(memory, "rss_bytes")?)?,
            number(field(memory, "heap_used_bytes")?)?,
            number(field(memory, "heap_limit_bytes")?)?,
        ),
        EventLoopSnapshot::new(
            number(field(event_loop, "count")?)?,
            number(field(event_loop, "mean_ns")?)?,
            number(field(event_loop, "p95_ns")?)?,
            number(field(event_loop, "max_ns")?)?,
            number(field(event_loop, "utilization")?)?,
        ),
    ))
}

fn expected_record(value: &Value) -> Result<Record, Box<dyn Error>> {
    let fields = value
        .as_array()
        .ok_or_else(|| fail("record must be an array"))?;
    match fields.as_slice() {
        [name, value] => Ok((
            text(name)?.to_owned(),
            number(value)?,
            BTreeMap::from([("service".to_owned(), "worker".to_owned())]),
        )),
        [name, value, label, label_value] => Ok((
            text(name)?.to_owned(),
            number(value)?,
            BTreeMap::from([
                ("service".to_owned(), "worker".to_owned()),
                (text(label)?.to_owned(), text(label_value)?.to_owned()),
            ]),
        )),
        _ => Err(fail(
            "record must be [name, value] or [name, value, label, value]",
        )),
    }
}

fn scripted_samples(
    steps: &[Value],
) -> Result<VecDeque<Result<ProcessSnapshot, String>>, Box<dyn Error>> {
    steps
        .iter()
        .map(|step| -> Result<_, Box<dyn Error>> {
            match step.get("error") {
                Some(error) => Ok(Err(text(error)?.to_owned())),
                None => Ok(Ok(parse_sample(field(step, "sample")?)?)),
            }
        })
        .collect()
}
fn scripted_baselines(
    steps: &[Value],
    initial: CpuSnapshot,
) -> Result<VecDeque<CpuSnapshot>, Box<dyn Error>> {
    steps
        .iter()
        .try_fold(
            (VecDeque::new(), initial),
            |(mut baselines, previous), step| {
                baselines.push_back(previous);
                let next = match step.get("sample") {
                    Some(sample) => parse_cpu(field(sample, "cpu")?)?,
                    None => previous,
                };
                Ok((baselines, next))
            },
        )
        .map(|(baselines, _)| baselines)
}

struct ReplaySource {
    samples: VecDeque<Result<ProcessSnapshot, String>>,
    cpu_baselines: VecDeque<CpuSnapshot>,
}

impl ProcessSource for ReplaySource {
    fn sample(&mut self, cpu_baseline: CpuSnapshot) -> Result<ProcessSnapshot, String> {
        let expected_baseline = self
            .cpu_baselines
            .pop_front()
            .ok_or_else(|| "process replay baselines exhausted".to_owned())?;
        if cpu_baseline.components_us() != expected_baseline.components_us() {
            return Err("process replay CPU baseline mismatched".to_owned());
        }
        self.samples
            .pop_front()
            .ok_or_else(|| "process replay exhausted".to_owned())?
    }
}

#[test]
fn process_collector_matches_original_replay() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let steps = field(&fixture, "steps")?
        .as_array()
        .ok_or_else(|| fail("steps must be an array"))?;
    let initial = field(&fixture, "initial")?;
    let initial_cpu = parse_cpu(field(initial, "cpu")?)?;
    let baseline = ProcessBaseline::new(number(field(initial, "at_ms")?)?, initial_cpu);
    let limit = field(&fixture, "cpu_limit")?;
    let cpu_limit = CpuLimitInput::new(
        number(field(limit, "parallelism_cores")?)?,
        Some(number(field(limit, "quota")?)?),
        Some(number(field(limit, "period")?)?),
    );
    let source = ReplaySource {
        samples: scripted_samples(steps)?,
        cpu_baselines: scripted_baselines(steps, initial_cpu)?,
    };
    let mut collector = ProcessCollector::new(source, baseline, cpu_limit);
    let option = MetricsOption {
        groups: Some(GroupRequest::Names(vec!["process".to_owned()])),
        ..MetricsOption::default()
    };
    let config = resolve_metrics_config(&option, &BTreeMap::new())
        .ok_or_else(|| fail("process metrics configuration was disabled"))?;
    let mut metrics = FactoryMetrics::new(Some(config), Service::Worker, Box::new(|| 0.0));
    steps
        .iter()
        .enumerate()
        .try_for_each(|(index, step)| -> TestResult {
            let mut collectors: [&mut dyn Collector; 1] = [&mut collector];
            let report = metrics.tick(0.0, &mut collectors);
            let expected_failures = step
                .get("error")
                .map(|error| text(error).map(str::to_owned))
                .transpose()?
                .into_iter()
                .collect::<Vec<_>>();
            if report.collector_failures != expected_failures {
                return Err(fail(format!(
                    "attempt {index} failures {:?} did not match {expected_failures:?}",
                    report.collector_failures
                )));
            }
            let actual: Vec<Record> = report
                .emitted
                .into_iter()
                .map(|record| (record.name, record.value, record.labels))
                .collect();
            let expected = field(step, "expected")?
                .as_array()
                .ok_or_else(|| fail("expected records must be an array"))?
                .iter()
                .map(expected_record)
                .collect::<Result<Vec<_>, _>>()?;
            if actual != expected {
                return Err(fail(format!(
                    "attempt {index} emitted {actual:?}, expected {expected:?}"
                )));
            }
            Ok(())
        })
}

#[test]
fn cpu_limit_cores_caps_quota_and_falls_back_when_unavailable() {
    assert_eq!(
        cpu_limit_cores(CpuLimitInput::new(8.0, Some(200_000.0), Some(100_000.0))),
        2.0
    );
    assert_eq!(
        cpu_limit_cores(CpuLimitInput::new(8.0, Some(2_000_000.0), Some(100_000.0))),
        8.0
    );
    assert_eq!(cpu_limit_cores(CpuLimitInput::new(8.0, None, None)), 8.0);
    assert_eq!(
        cpu_limit_cores(CpuLimitInput::new(8.0, Some(-1.0), Some(100_000.0))),
        8.0
    );
}

#[test]
fn invalid_cpu_intervals_do_not_emit_negative_or_spurious_cores() {
    struct OneSample(ProcessSnapshot);
    impl ProcessSource for OneSample {
        fn sample(&mut self, _: CpuSnapshot) -> Result<ProcessSnapshot, String> {
            Ok(self.0)
        }
    }

    for (at_ms, user_us, system_us, expected) in [
        (50.0, 20_000.0, 5_000.0, None),
        (100.0, 20_000.0, 5_000.0, None),
        (150.0, -1.0, 5_000.0, None),
        (150.0, 20_000.0, f64::NAN, None),
        (f64::INFINITY, 20_000.0, 5_000.0, None),
        (150.0, 20_000.0, 5_000.0, Some(0.5)),
        (150.0, 0.0, 0.0, Some(0.0)),
    ] {
        let cpu = CpuSnapshot::new(0.0, 0.0);
        let sample = ProcessSnapshot::new(
            at_ms,
            CpuUsageDelta::new(user_us, system_us),
            cpu,
            1.0,
            MemorySnapshot::new(1.0, 1.0, 2.0),
            EventLoopSnapshot::new(1.0, 20_000_000.0, 20_000_000.0, 20_000_000.0, 0.0),
        );
        let mut collector = ProcessCollector::new(
            OneSample(sample),
            ProcessBaseline::new(100.0, cpu),
            CpuLimitInput::new(4.0, None, None),
        );
        let config = resolve_metrics_config(
            &MetricsOption {
                groups: Some(GroupRequest::All),
                ..MetricsOption::default()
            },
            &BTreeMap::new(),
        );
        let mut metrics = FactoryMetrics::new(config, Service::Worker, Box::new(|| 0.5));
        let report = metrics.tick(0.0, &mut [&mut collector]);
        assert_eq!(
            report
                .emitted
                .iter()
                .find(|entry| entry.name == "scarlett_factory_process_cpu_cores")
                .map(|entry| entry.value),
            expected,
        );
        assert!(
            report
                .emitted
                .iter()
                .any(|entry| entry.name == "scarlett_factory_process_uptime_ms")
        );
    }
}
