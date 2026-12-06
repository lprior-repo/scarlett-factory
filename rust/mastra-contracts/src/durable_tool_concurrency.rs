//! Pure port of the pinned Mastra durable tool-call concurrency classifier.
//! Source: mastra-rust-reference f342fd8c07f68339b254d15efa4ce91028efb116
//! packages/core/src/agent/durable/workflows/shared/tool-call-concurrency.ts

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolMetadata<'a> {
    pub name: &'a str,
    pub require_approval: bool,
    pub has_suspend_schema: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolCall<'a> {
    pub tool_name: &'a str,
    /// None = absent; Some(None) = null (restriction cleared).
    pub active_tools: Option<Option<&'a [&'a str]>>,
    pub require_approval: bool,
    pub has_suspend_schema: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    Available,
    Called,
    /// Runtime values outside the public TypeScript union use the available-tool path.
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Options<'a> {
    pub require_tool_approval: bool,
    pub tool_call_concurrency: Option<f64>,
    pub concurrency_limit: Option<f64>,
    pub strategy: Option<Strategy>,
    /// None = absent; Some(None) = null; Some(Some(names)) = restricted.
    pub active_tools: Option<Option<&'a [&'a str]>>,
}

const DEFAULT_CONCURRENCY: f64 = 10.0;

fn positive_limit(limit: Option<f64>) -> f64 {
    match limit.filter(|value| *value > 0.0) {
        Some(value) => value,
        None => DEFAULT_CONCURRENCY,
    }
}

fn normalized(options: &Options<'_>) -> (f64, Strategy) {
    match options.tool_call_concurrency {
        Some(value) => (positive_limit(Some(value)), Strategy::Available),
        None => (
            positive_limit(options.concurrency_limit),
            match options.strategy {
                Some(strategy) => strategy,
                None => Strategy::Available,
            },
        ),
    }
}

/// Resolves the effective foreach concurrency from serialized options and calls.
pub fn resolve_durable_tool_call_concurrency(
    options: &Options<'_>,
    tools_metadata: &[ToolMetadata<'_>],
    tool_calls: &[ToolCall<'_>],
) -> f64 {
    if options.require_tool_approval
        || tool_calls
            .iter()
            .any(|call| call.require_approval || call.has_suspend_schema)
    {
        return 1.0;
    }

    let (limit, strategy) = normalized(options);
    let requires_sequential = match strategy {
        Strategy::Called => tools_metadata.iter().any(|tool| {
            !tool.name.is_empty()
                && tool_calls.iter().any(|call| call.tool_name == tool.name)
                && (tool.require_approval || tool.has_suspend_schema)
        }),
        Strategy::Available | Strategy::Other => {
            let stamped = tool_calls
                .iter()
                .find_map(|call| call.active_tools.as_ref());
            let active_tools = match stamped {
                Some(stamped_tools) => Some(stamped_tools),
                None => options.active_tools.as_ref(),
            };
            tools_metadata.iter().any(|tool| {
                let included = match active_tools {
                    None | Some(None) => true,
                    Some(Some(names)) => names.contains(&tool.name),
                };
                included && (tool.require_approval || tool.has_suspend_schema)
            })
        }
    };
    if requires_sequential { 1.0 } else { limit }
}

pub fn tool_calls_run_side_by_side(
    options: &Options<'_>,
    tools_metadata: &[ToolMetadata<'_>],
    tool_calls: &[ToolCall<'_>],
) -> bool {
    tool_calls.len() > 1
        && resolve_durable_tool_call_concurrency(options, tools_metadata, tool_calls) > 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, require_approval: bool, has_suspend_schema: bool) -> ToolMetadata<'_> {
        ToolMetadata {
            name,
            require_approval,
            has_suspend_schema,
        }
    }

    fn call(name: &str) -> ToolCall<'_> {
        ToolCall {
            tool_name: name,
            active_tools: None,
            require_approval: false,
            has_suspend_schema: false,
        }
    }

    #[test]
    fn defaults_and_configured_limits_match_source() {
        assert_eq!(
            resolve_durable_tool_call_concurrency(&Options::default(), &[], &[]),
            10.0
        );
        assert_eq!(
            resolve_durable_tool_call_concurrency(
                &Options {
                    tool_call_concurrency: Some(3.5),
                    ..Options::default()
                },
                &[],
                &[],
            ),
            3.5
        );
        assert_eq!(
            resolve_durable_tool_call_concurrency(
                &Options {
                    tool_call_concurrency: Some(0.0),
                    ..Options::default()
                },
                &[],
                &[],
            ),
            10.0
        );
    }

    #[test]
    fn skipped_active_suspend_tool_forces_sequential_unless_called_strategy() {
        let metadata = [tool("safe", false, false), tool("approval", true, false)];
        let calls = [call("safe")];
        assert_eq!(
            resolve_durable_tool_call_concurrency(
                &Options {
                    tool_call_concurrency: Some(5.0),
                    ..Options::default()
                },
                &metadata,
                &calls,
            ),
            1.0
        );
        assert_eq!(
            resolve_durable_tool_call_concurrency(
                &Options {
                    concurrency_limit: Some(5.0),
                    strategy: Some(Strategy::Called),
                    ..Options::default()
                },
                &metadata,
                &calls,
            ),
            5.0
        );
    }

    #[test]
    fn first_step_stamp_overrides_run_scope_and_null_stamp_clears_restriction() {
        let metadata = [tool("safe", false, false), tool("approval", true, false)];
        let safe_only = ["safe"];
        let approval_only = ["approval"];
        let first_restricts = [
            ToolCall {
                active_tools: Some(Some(&safe_only)),
                ..call("safe")
            },
            ToolCall {
                active_tools: Some(None),
                ..call("safe")
            },
        ];
        assert_eq!(
            resolve_durable_tool_call_concurrency(
                &Options {
                    tool_call_concurrency: Some(4.0),
                    active_tools: Some(Some(&approval_only)),
                    ..Options::default()
                },
                &metadata,
                &first_restricts,
            ),
            4.0
        );

        let first_clears = [
            ToolCall {
                active_tools: Some(None),
                ..call("safe")
            },
            ToolCall {
                active_tools: Some(Some(&safe_only)),
                ..call("safe")
            },
        ];
        assert_eq!(
            resolve_durable_tool_call_concurrency(
                &Options {
                    tool_call_concurrency: Some(4.0),
                    active_tools: Some(Some(&safe_only)),
                    ..Options::default()
                },
                &metadata,
                &first_clears,
            ),
            1.0
        );
    }

    #[test]
    fn provider_defined_call_stamps_are_checked_without_metadata() {
        let calls = [
            call("safe"),
            ToolCall {
                has_suspend_schema: true,
                ..call("provider_defined")
            },
        ];
        assert_eq!(
            resolve_durable_tool_call_concurrency(
                &Options {
                    tool_call_concurrency: Some(6.0),
                    ..Options::default()
                },
                &[tool("safe", false, false)],
                &calls,
            ),
            1.0
        );
    }

    #[test]
    fn unknown_strategy_uses_available_tools_and_non_json_float_is_preserved() {
        assert_eq!(
            resolve_durable_tool_call_concurrency(
                &Options {
                    tool_call_concurrency: Some(f64::INFINITY),
                    ..Options::default()
                },
                &[],
                &[],
            ),
            f64::INFINITY
        );
        assert_eq!(
            resolve_durable_tool_call_concurrency(
                &Options {
                    concurrency_limit: Some(2.0),
                    strategy: Some(Strategy::Other),
                    ..Options::default()
                },
                &[tool("approval", true, false)],
                &[call("safe")],
            ),
            1.0
        );
    }

    #[test]
    fn called_strategy_ignores_empty_names_and_side_by_side_requires_a_batch() {
        assert_eq!(
            resolve_durable_tool_call_concurrency(
                &Options {
                    concurrency_limit: Some(2.0),
                    strategy: Some(Strategy::Called),
                    ..Options::default()
                },
                &[tool("", true, false)],
                &[call("")],
            ),
            2.0
        );
        let options = Options {
            tool_call_concurrency: Some(4.0),
            ..Options::default()
        };
        assert!(!tool_calls_run_side_by_side(&options, &[], &[call("one")]));
        assert!(tool_calls_run_side_by_side(
            &options,
            &[],
            &[call("one"), call("two")]
        ));
    }
}
