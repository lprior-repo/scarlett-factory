import { pathToFileURL } from "node:url";
import { resolve } from "node:path";

const factoryDist = process.env.FACTORY_DIST;
if (!factoryDist) throw new Error("FACTORY_DIST is required");

const [failureModule, dispatchModule, coreErrorModule] = await Promise.all([
  import(pathToFileURL(resolve(factoryDist, "rules/public-failure-reason.js"))),
  import(pathToFileURL(resolve(factoryDist, "rules/dispatch-errors.js"))),
  import(pathToFileURL(resolve(factoryDist, "../../core/dist/error/index.js"))),
]);

const { FACTORY_ERROR_NAMES, causeOf, isProviderCallError, publicFailureReason } = failureModule;
const { FactoryRuleRejectedError } = dispatchModule;
const { classifyProviderError } = coreErrorModule;

const failureCodes = [
  null,
  "session_unavailable",
  "source_control_missing",
  "source_repository_missing",
  "source_repository_ambiguous",
  "unsupported_provider_item",
  "notification_delivery_failed",
  "run_terminal_event_missing",
  "run_incomplete",
  "skill_delivery_ambiguous",
  "run_overdue",
  "plan_approval_limit",
  "repository_git_missing",
  "repository_sandbox_unresponsive",
  "repository_egress_blocked",
  "repository_clone_failed",
  "repository_pull_failed",
  "repository_push_failed",
  "repository_commit_failed",
  "repository_cli_missing",
  "repository_pr_failed",
  "run_configuration_invalid",
  "run_credentials_unavailable",
  "run_user_unauthenticated",
  "factory_org_key_missing",
  "run_failed",
  "unknown",
  "plan_awaiting_approval",
  "run_awaiting_input",
];

function mapData(value) {
  if (Array.isArray(value)) return value.map(mapData);
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([key, nested]) => [key, mapData(nested)]));
  }
  return value;
}

function makeError(spec) {
  if (spec === null || typeof spec !== "object") return spec;
  if (Array.isArray(spec)) return spec.map(mapData);
  const error = spec.$class === "FactoryRuleRejectedError"
    ? new FactoryRuleRejectedError(spec.code, spec.reason)
    : new Error(typeof spec.message === "string" ? spec.message : "");
  if (typeof spec.name === "string") error.name = spec.name;
  if (typeof spec.constructorName === "string") {
    Object.defineProperty(error, "constructor", {
      value: { name: spec.constructorName },
      configurable: true,
    });
  }
  Object.entries(spec)
    .filter(([key]) => !["$class", "constructorName", "message", "name", "reason"].includes(key))
    .forEach(([key, value]) => {
      error[key] = key === "cause" ? makeError(value) : mapData(value);
    });
  return error;
}

function chainWithErrorAtDepth(depth) {
  const nested = { name: "TypeError", constructorName: "TypeError", message: "PRIVATE terminal detail" };
  return Array.from({ length: depth }, () => ({ name: "Error", message: "PRIVATE wrapped detail" }))
    .reduceRight((cause, wrapper) => ({ ...wrapper, cause }), nested);
}

const cases = failureCodes.map((code) => ({
  name: `label_${code ?? "null"}`,
  code,
  error: null,
}));

cases.push(...[...FACTORY_ERROR_NAMES].map((name) => ({
  name: `factory_name_${name}`,
  code: "run_failed",
  error: { name, message: "PRIVATE factory detail" },
})));

cases.push(
  {
    name: "nested_provider_auth_private_detail",
    code: "run_failed",
    error: {
      name: "Error",
      message: "PRIVATE outer detail",
      cause: {
        name: "AI_APICallError",
        constructorName: "AI_APICallError",
        statusCode: 401,
        message: "PRIVATE provider key detail",
        responseBody: "{\"error\":{\"message\":\"PRIVATE account explanation\"}}",
      },
    },
  },
  {
    name: "nested_factory_provider_timeout",
    code: "run_failed",
    error: {
      name: "Error",
      message: "PRIVATE wrapper detail",
      cause: {
        name: "BoardWriteError",
        constructorName: "BoardWriteError",
        cause: {
          name: "APICallError",
          constructorName: "APICallError",
          statusCode: 504,
          message: "PRIVATE timeout detail",
        },
      },
    },
  },
  {
    name: "rule_rejection_public_detail",
    code: "run_failed",
    error: {
      $class: "FactoryRuleRejectedError",
      code: "forbidden",
      reason: "PRIVATE board refusal detail",
    },
  },
  {
    name: "same_name_without_rule_rejection_instance",
    code: "run_failed",
    error: {
      name: "FactoryRuleRejectedError",
      code: "forbidden",
      message: "PRIVATE lookalike detail",
    },
  },
  {
    name: "bundler_suffix_constructor_name",
    code: "run_failed",
    error: {
      name: "Error",
      constructorName: "WorkItemRepositoryError$3",
      message: "PRIVATE constructor detail",
    },
  },
  {
    name: "built_in_constructor_fallback",
    code: "run_failed",
    error: {
      name: "Error",
      constructorName: "TimeoutError",
      message: "PRIVATE timeout message",
    },
  },
  {
    name: "provider_status_fallback_without_name",
    code: "run_failed",
    error: {
      statusCode: 429,
      responseBody: "too many requests",
      message: "PRIVATE retry detail",
    },
  },
  {
    name: "provider_unknown_suppresses_private_message",
    code: "run_failed",
    error: {
      name: "APICallError",
      message: "PRIVATE organization and token details",
    },
  },
  {
    name: "provider_context_overflow_from_response_body",
    code: "run_failed",
    error: {
      name: "APICallError",
      statusCode: 503,
      responseBody: "{\"error\":{\"message\":\"maximum context length exceeded\"}}",
    },
  },
  {
    name: "provider_quota_from_status",
    code: "run_failed",
    error: { name: "APICallError", statusCode: 402, message: "PRIVATE quota response" },
  },
  {
    name: "provider_rate_limit_from_usage_window",
    code: "run_failed",
    error: {
      name: "APICallError",
      statusCode: 429,
      responseBody: "weekly limit; retry in 12 seconds",
    },
  },
  {
    name: "provider_model_rejected_from_message",
    code: "run_failed",
    error: { name: "APICallError", message: "model_not_found" },
  },
  {
    name: "provider_tool_history_rejected_from_message",
    code: "run_failed",
    error: { name: "APICallError", message: "tool_call_ids did not respond" },
  },
  {
    name: "provider_timeout_from_status",
    code: "run_failed",
    error: { name: "APICallError", statusCode: 504 },
  },
  {
    name: "provider_unavailable_from_status",
    code: "run_failed",
    error: { name: "APICallError", statusCode: 503 },
  },
  {
    name: "provider_invalid_request_from_status",
    code: "run_failed",
    error: { name: "APICallError", statusCode: 400 },
  },
  {
    name: "provider_http_phrase_fallback",
    code: "run_failed",
    error: { name: "APICallError", message: "Bad Request" },
  },
  {
    name: "provider_http_status_outside_public_range",
    code: "run_failed",
    error: { name: "APICallError", statusCode: 600 },
  },
  {
    name: "provider_detection_by_property_presence",
    code: "run_failed",
    error: { statusCode: null },
  },
  {
    name: "cause_at_depth_eight_is_used",
    code: "run_failed",
    error: chainWithErrorAtDepth(7),
  },
  {
    name: "cause_beyond_depth_eight_is_ignored",
    code: "run_failed",
    error: chainWithErrorAtDepth(8),
  },
  {
    name: "primitive_cause_is_returned_but_not_classified",
    code: "run_failed",
    error: { name: "Error", message: "PRIVATE wrapper", cause: "PRIVATE primitive cause" },
  },
  {
    name: "null_cause_is_present_but_not_classified",
    code: "run_failed",
    error: { name: "Error", cause: null },
  },
  {
    name: "non_provider_builtin_name_fallback",
    code: "run_failed",
    error: { name: "TypeError", message: "PRIVATE type error" },
  },
  {
    name: "factory_error_name_only_detail",
    code: "run_failed",
    error: { name: "BoardWriteError", message: "PRIVATE board write detail" },
  },
);

cases.push(...[
  "invalid_transition",
  "missing_binding",
  "stale",
  "timeout",
  "rule_error",
  "causal_depth_exceeded",
  "repeated_transition",
  "approval_required",
  "card_busy",
].map((code) => ({
  name: `rule_rejection_${code}`,
  code: "run_failed",
  error: { $class: "FactoryRuleRejectedError", code, reason: `PRIVATE ${code} rejection` },
})));

cases.push(...[
  "AbortError",
  "EvalError",
  "RangeError",
  "ReferenceError",
  "SyntaxError",
  "TimeoutError",
  "TypeError",
  "URIError",
].map((name) => ({
  name: `builtin_name_${name}`,
  code: "run_failed",
  error: { name, message: `PRIVATE ${name} detail` },
})));

cases.push(...[
  ["spaced_access_denied", "Access denied"],
  ["unsupported_retry_unit", "Weekly limit; retry in 30 mins"],
  ["retry_requires_word_boundary", "Weekly limit; pretry in 30s"],
  ["singular_credit_remaining", "No credit remaining"],
  ["mixed_model_separators", "No_such model"],
  ["unseparated_unavailable", "temporarilyunavailable"],
].map(([name, message]) => ({
  name,
  code: "run_failed",
  error: { name: "APICallError", message },
})));

const captured = cases.map(({ name, code, error: spec }) => {
  const error = makeError(spec);
  const cause = causeOf(error);
  return {
    name,
    code,
    error: spec,
    result: publicFailureReason(code, error),
    providerCall: isProviderCallError(error),
    providerKind: classifyProviderError(error),
    causePresent: cause !== undefined,
    causeName: cause && typeof cause === "object" && typeof cause.name === "string" ? cause.name : null,
  };
});

process.stdout.write(`${JSON.stringify({ factoryErrorNames: [...FACTORY_ERROR_NAMES], cases: captured }, null, 2)}\n`);
