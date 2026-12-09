import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const dist = process.env.FACTORY_DIST;
if (!dist) throw new Error("FACTORY_DIST must point to @mastra/factory/dist");

const { describeRunError } = await import(pathToFileURL(resolve(dist, "packages/_internals/factory-contract/dist/index.js")).href);

const cases = [
  {
    name: "provider_auth_required",
    error: { name: "ProviderAuthRequiredError", message: "Sign in to continue.", modelId: "anthropic/claude-sonnet-4" }
  },
  {
    name: "provider_quota_exhausted",
    error: {
      name: "APICallError",
      statusCode: 402,
      message: "Payment Required",
      responseBody: JSON.stringify({ error: { message: "You exceeded your current quota." } }),
      modelId: "openai/gpt-4o"
    }
  },
  {
    name: "mastra_gateway_credits_exhausted",
    error: {
      name: "APICallError",
      statusCode: 402,
      message: "Payment Required",
      responseBody: JSON.stringify({ error: { message: "Insufficient gateway credits." } }),
      modelId: "mastra/anthropic/claude-sonnet-4"
    }
  },
  {
    name: "provider_rate_limit",
    error: { name: "APICallError", statusCode: 429, code: "rate_limit_error", message: "Too many requests." }
  },
  {
    name: "context_window_rejected",
    error: {
      name: "APICallError",
      statusCode: 400,
      code: "invalid_request_error",
      message: "Maximum context length exceeded.",
      modelId: "openai/gpt-4o"
    }
  },
  {
    name: "model_not_found",
    error: {
      name: "APICallError",
      statusCode: 404,
      code: "model_not_found",
      message: "The model was not found.",
      modelId: "openai/missing-model"
    }
  },
  {
    name: "provider_model_from_request_body_values",
    error: {
      name: "APICallError",
      statusCode: 429,
      message: "Too many requests.",
      requestBodyValues: { model: " openai/gpt-4o " }
    }
  },
  {
    name: "tool_history_rejected",
    error: {
      name: "APICallError",
      statusCode: 400,
      code: "invalid_request_error",
      message: "No tool output found for function call call_123.",
      modelId: "openai/gpt-4o"
    }
  },
  {
    name: "memory_model_auth_required",
    error: {
      name: "ProviderAuthRequiredError",
      message: "Observational memory observer summarizer failed: Sign in to continue.",
      modelId: "anthropic/claude-sonnet-4"
    }
  },
  {
    name: "memory_model_rejected",
    error: {
      name: "APICallError",
      statusCode: 404,
      code: "model_not_found",
      message: "Observational memory observer summarizer failed: The model was not found.",
      modelId: "openai/missing-model"
    }
  },
  {
    name: "provider_unavailable",
    error: { name: "APICallError", statusCode: 503, message: "Service temporarily unavailable.", modelId: "openai/gpt-4o" }
  },
  {
    name: "provider_request_timeout",
    error: { name: "APICallError", statusCode: 408, message: "Request timed out.", modelId: "openai/gpt-4o" }
  },
  {
    name: "invalid_provider_request_with_body_reason",
    error: {
      name: "APICallError",
      statusCode: 400,
      code: "invalid_request_error",
      message: "Bad Request",
      responseBody: JSON.stringify({ error: { message: "Malformed request for this model." } }),
      modelId: "openai/gpt-4o"
    }
  },
  {
    name: "unclassified_run_error",
    error: { name: "Error", message: "Unexpected failure." }
  },
  {
    name: "unclassified_provider_call",
    error: { name: "APICallError", message: "Connection reset by peer.", modelId: "openai/gpt-4o" }
  },
  {
    name: "provider_error_details_in_cause",
    error: {
      name: "Error",
      message: "Run failed.",
      cause: {
        name: "APICallError",
        statusCode: 402,
        message: "Payment Required",
        responseBody: JSON.stringify({ error: { message: "Insufficient quota." } }),
        modelId: "anthropic/claude-sonnet-4"
      }
    }
  },
  {
    name: "gateway_host_in_provider_url",
    error: {
      name: "APICallError",
      statusCode: 402,
      message: "Payment Required",
      url: "https://edge.gateway-api.mastra.ai/v1/chat",
      modelId: "anthropic/claude-sonnet-4"
    }
  }
];
cases.push(...[
  ["spaced_access_denied", "Access denied"],
  ["unsupported_retry_unit_is_still_quota", "Weekly limit; retry in 30 secs"],
  ["retry_requires_a_word_boundary", "Weekly limit; pretry in 30s"],
  ["bounded_retry_still_renews", "Weekly limit; retry in 30 seconds"],
  ["singular_credit_remaining_is_not_billing", "No credit remaining"],
  ["mixed_model_separators", "No_such model"],
  ["unseparated_unavailable", "serviceunavailable"],
  ["trailing_periods_are_preserved", "Access denied.."],
].map(([name, message]) => ({ name, error: { name: "APICallError", message } })));

for (const testCase of cases) {
  process.stdout.write(`${JSON.stringify({ kind: "run_error_description", case: testCase.name, input: { error: testCase.error }, expected: describeRunError(testCase.error) })}\n`);
}
