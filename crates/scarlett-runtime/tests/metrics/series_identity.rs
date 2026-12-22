use scarlett_runtime::metrics::{FactoryMetrics, MetricsConfig, Service, labels};

#[test]
fn labels_with_delimiters_do_not_merge_distinct_series() {
    let config = MetricsConfig {
        groups: ["process".to_owned()].into(),
        interval_ms: 60_000.0,
        max_per_minute: 100.0,
        unknown_groups: Vec::new(),
    };
    let mut metrics = FactoryMetrics::new(Some(config), Service::All, Box::new(|| 0.5));
    let first = labels(&[("a", "x,b=y")]);
    let second = labels(&[("a", "x"), ("b", "y")]);
    metrics.count("process", "calls", &first, 2.0);
    metrics.count("process", "calls", &second, 3.0);
    metrics.observe("process", "timing", 11.0, &first);
    metrics.observe("process", "timing", 19.0, &second);
    let report = metrics.tick(0.0, &mut []);
    let values = |name| {
        report
            .emitted
            .iter()
            .filter(|record| record.name == name)
            .map(|record| record.value)
            .collect::<Vec<_>>()
    };
    assert_eq!(values("calls"), [2.0, 3.0]);
    assert_eq!(values("timing_count"), [1.0, 1.0]);
    assert_eq!(values("timing"), [11.0, 11.0, 11.0, 19.0, 19.0, 19.0]);
}
