use std::collections::BTreeMap;

use scarlett_runtime::metrics::{
    MetricsOption, Service, js_number, metrics_service, resolve_metrics_config,
};

#[test]
fn metrics_config_trims_ecmascript_whitespace_only() {
    let env = BTreeMap::from([
        (
            "FACTORY_METRICS".into(),
            "\u{feff}process,\u{feff}redis".into(),
        ),
        ("FACTORY_METRICS_INTERVAL_MS".into(), "\u{feff}45000".into()),
        ("FACTORY_METRICS_MAX_PER_MIN".into(), "75\u{feff}".into()),
        ("SCARLETT_WORKERS".into(), "\u{feff}false".into()),
    ]);
    let Some(config) = resolve_metrics_config(&MetricsOption::default(), &env) else {
        unreachable!("valid metrics options");
    };
    assert!(config.groups.contains("process"));
    assert!(config.groups.contains("redis"));
    assert!(config.unknown_groups.is_empty());
    assert_eq!(config.interval_ms, 45_000.0);
    assert_eq!(config.max_per_minute, 75.0);
    assert_eq!(metrics_service(&env), Service::Api);
    assert!(js_number("\u{0085}75").is_nan());
    assert_eq!(js_number("\u{2028}0x4B\u{2029}"), 75.0);
}
