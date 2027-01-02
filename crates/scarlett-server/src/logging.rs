//! The operator's log: what `SCARLETT_LOG` selects, written to stderr.

use std::ffi::OsStr;

use tracing::Subscriber;
use tracing_subscriber::filter::{EnvFilter, LevelFilter, Targets};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const DEFAULT_FILTER: &str = "info";

/// Dependency targets that can log provider replies, credentials, headers or
/// URLs, with the most each may log. A target matches by prefix, so `rig`
/// covers `rig_core`, `rig_reqwest` and `rig::completions`. The limits hold
/// under every filter that does not name the target itself.
const LIMITS: [(&str, LevelFilter); 10] = [
    // Logs the raw text of provider stream errors at warn.
    ("rig", LevelFilter::OFF),
    // Logs unrecognised DATABASE_URL parameters and whole pgpass lines at warn.
    ("sqlx_postgres::options", LevelFilter::OFF),
    ("sqlx", LevelFilter::WARN),
    ("axum", LevelFilter::WARN),
    ("hyper", LevelFilter::WARN),
    ("h2", LevelFilter::WARN),
    ("reqwest", LevelFilter::WARN),
    ("rustls", LevelFilter::WARN),
    ("tungstenite", LevelFilter::WARN),
    ("tokio_tungstenite", LevelFilter::WARN),
];

/// Installs the subscriber. Problems are printed, never fatal.
pub(crate) fn install() {
    let configured = std::env::var_os("SCARLETT_LOG");
    let (subscriber, problem) = subscriber(configured.as_deref(), std::io::stderr);
    if let Err(error) = subscriber.try_init() {
        eprintln!("could not install the log subscriber: {error}");
    }
    if let Some(problem) = problem {
        eprintln!("{problem}");
    }
}

/// The subscriber for a configured `SCARLETT_LOG` value and, when that value
/// is unusable, one line describing the problem.
pub(crate) fn subscriber<W>(
    configured: Option<&OsStr>,
    writer: W,
) -> (impl Subscriber + Send + Sync + 'static, Option<String>)
where
    W: for<'writer> MakeWriter<'writer> + Send + Sync + 'static,
{
    let (filter, problem) = filter(configured);
    let subscriber = tracing_subscriber::registry()
        .with(limits(filter))
        .with(EnvFilter::new(filter))
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(writer)
                .with_ansi(false),
        );
    (subscriber, problem)
}

/// The filter to use. An unusable value falls back to the default filter.
fn filter(configured: Option<&OsStr>) -> (&str, Option<String>) {
    let Some(value) = configured else {
        return (DEFAULT_FILTER, None);
    };
    let Some(value) = value.to_str() else {
        let problem = "SCARLETT_LOG is not valid UTF-8; using the default filter";
        return (DEFAULT_FILTER, Some(problem.to_owned()));
    };
    let value = value.trim();
    if value.is_empty() {
        return (DEFAULT_FILTER, None);
    }
    match EnvFilter::try_new(value) {
        Ok(_) => (value, None),
        Err(error) => (
            DEFAULT_FILTER,
            Some(format!(
                "SCARLETT_LOG is not a valid log filter ({error}); using the default filter"
            )),
        ),
    }
}

/// [`LIMITS`], lifted for each target that `filter` names.
fn limits(filter: &str) -> Targets {
    let limits = Targets::new()
        .with_default(LevelFilter::TRACE)
        .with_targets(LIMITS);
    named_targets(filter)
        .into_iter()
        .fold(limits, |limits, target| {
            limits.with_target(target, LevelFilter::TRACE)
        })
}

/// The targets a filter names. A directive is `target[span{fields}]=level`
/// with every part optional; a bare word is a level when it parses as one.
fn named_targets(filter: &str) -> Vec<&str> {
    let mut depth = 0_i32;
    filter
        .split(|c: char| {
            match c {
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                _ => {}
            }
            c == ',' && depth == 0
        })
        .filter_map(|directive| {
            let target = directive.split(['[', '=']).next()?.trim();
            let is_level = target == directive.trim() && target.parse::<LevelFilter>().is_ok();
            (!target.is_empty() && !is_level).then_some(target)
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod capture {
    use std::io;
    use std::sync::{Arc, Mutex, PoisonError};

    use tracing_subscriber::fmt::MakeWriter;

    /// Collects log output for assertions.
    #[derive(Clone, Default)]
    pub(crate) struct Capture(Arc<Mutex<Vec<u8>>>);

    impl Capture {
        pub(crate) fn text(&self) -> String {
            let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            String::from_utf8_lossy(&bytes).into_owned()
        }
    }

    impl io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            held.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl MakeWriter<'_> for Capture {
        type Writer = Self;

        fn make_writer(&self) -> Self {
            self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::capture::Capture;
    use super::{DEFAULT_FILTER, filter, named_targets, subscriber};
    use std::ffi::OsStr;

    /// Everything logged by a run of `events` under `configured`.
    fn logged(configured: Option<&str>, events: impl FnOnce()) -> String {
        let capture = Capture::default();
        let (subscriber, problem) = subscriber(configured.map(OsStr::new), capture.clone());
        assert_eq!(problem, None);
        tracing::subscriber::with_default(subscriber, events);
        capture.text()
    }

    fn dependency_events() {
        tracing::error!(target: "rig_core::providers::openai::wire::chat::finish", "rig-secret");
        tracing::error!(target: "rig::completions", "rig-secret");
        tracing::warn!(target: "sqlx_postgres::options::parse", "dsn-secret");
        tracing::debug!(target: "hyper_util::client", "http-secret");
        tracing::debug!(target: "h2::codec", "http-secret");
        tracing::warn!(target: "sqlx::query", "slow-statement");
        tracing::info!(target: "dev::units", "own-event");
    }

    #[test]
    fn operator_filter_controls_event_levels_and_preserves_run_fields() {
        let emit = || {
            tracing::info!(run_id = 342, "worker accepted");
            tracing::warn!(run_id = 815, "worker delayed");
        };
        let warnings = logged(Some("warn"), emit);
        assert!(!warnings.contains("worker accepted"));
        assert!(warnings.contains("worker delayed") && warnings.contains("run_id=815"));
        let details = logged(Some("info"), emit);
        assert!(details.contains("worker accepted") && details.contains("run_id=342"));
    }

    #[test]
    fn unset_or_blank_uses_the_default_filter() {
        assert_eq!(filter(None), (DEFAULT_FILTER, None));
        assert_eq!(filter(Some(OsStr::new("   "))), (DEFAULT_FILTER, None));
    }

    #[test]
    fn valid_filter_is_used_as_written() {
        assert_eq!(
            filter(Some(OsStr::new(" scarlett_runtime=debug,info "))),
            ("scarlett_runtime=debug,info", None)
        );
    }

    #[test]
    fn unusable_filter_reports_one_line_and_falls_back() {
        use std::os::unix::ffi::OsStrExt;

        for (value, expected) in [
            (
                OsStr::new("scarlett=verbose"),
                "SCARLETT_LOG is not a valid log filter",
            ),
            (
                OsStr::from_bytes(b"info\xff"),
                "SCARLETT_LOG is not valid UTF-8",
            ),
        ] {
            let (used, problem) = filter(Some(value));
            assert_eq!(used, DEFAULT_FILTER);
            let problem = problem.expect("an unusable filter must be reported");
            assert!(problem.starts_with(expected), "{problem}");
            assert!(!problem.contains('\n'));
        }
    }

    #[test]
    fn named_targets_are_the_targets_and_not_the_levels() {
        assert_eq!(
            named_targets("info, rig_core=warn,hyper,[request{a=1,b=2}]=trace,h2[conn{id}]=debug"),
            ["rig_core", "hyper", "h2"]
        );
    }

    #[test]
    fn dependency_limits_hold_under_default_and_custom_filters() {
        for configured in [
            None,
            Some("debug"),
            Some("trace"),
            Some("dev=debug,scarlett_runtime=debug,scarlett_core=debug,warn"),
        ] {
            let output = logged(configured, dependency_events);
            assert!(!output.contains("secret"), "{configured:?}: {output}");
            assert!(
                output.contains("slow-statement"),
                "{configured:?}: {output}"
            );
        }
        assert!(logged(None, dependency_events).contains("own-event"));
    }

    #[test]
    fn a_span_directive_does_not_lift_the_limits() {
        let output = logged(Some("info,[turn]=trace"), || {
            tracing::info_span!("turn").in_scope(dependency_events);
        });
        assert!(output.contains("own-event"), "{output}");
        assert!(!output.contains("secret"), "{output}");
    }

    #[test]
    fn naming_a_target_lifts_only_its_own_limit() {
        let output = logged(Some("info,rig_core=warn"), dependency_events);
        assert_eq!(output.matches("rig-secret").count(), 1, "{output}");
        assert!(!output.contains("dsn-secret"), "{output}");
        assert!(!output.contains("http-secret"), "{output}");
    }
}
