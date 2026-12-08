// Generates Responses-continuation vectors from the shipped Mastra converter.
// Run via build-vectors.sh under `bwrap --unshare-net`; prints JSONL to stdout.
import { homedir } from "node:os";
import { join } from "node:path";

const shipped = join(homedir(), ".cache/tmp/vecgen/dist/netlify-BT7R5zDf.js");
const { convertToOpenAIResponsesInput } = await import(shipped);

const bp = { mode: "explicit" };
const pc = (index, count, extra = {}) => ({
  openai: {
    parallelToolCall: {
      itemId: "fc_group",
      toolCallId: "pc_1",
      toolName: "multi",
      input: '{"calls":2}',
      index,
      count,
      ...extra,
    },
  },
});
const user = { role: "user", content: [{ type: "text", text: "hi" }] };
const call = (toolCallId, toolName, input, itemId, providerOptions) => ({
  type: "tool-call",
  toolCallId,
  toolName,
  input,
  providerOptions: { openai: { itemId, ...providerOptions?.openai } },
});
const result = (toolCallId, toolName, output, providerOptions) => ({
  type: "tool-result",
  toolCallId,
  toolName,
  output,
  ...(providerOptions && { providerOptions }),
});

const cases = [
  {
    name: "text_reference_non_reasoning",
    options: { store: true, isReasoningModel: false, hasPreviousResponseId: false, systemMessageMode: "system" },
    prompt: [
      user,
      { role: "assistant", content: [{ type: "text", text: "ok", providerOptions: { openai: { itemId: "msg_1" } } }] },
    ],
  },
  {
    name: "text_inline_reasoning_model_without_reasoning_item",
    options: { store: true, isReasoningModel: true, hasPreviousResponseId: false, systemMessageMode: "system" },
    prompt: [
      user,
      { role: "assistant", content: [{ type: "text", text: "ok", providerOptions: { openai: { itemId: "msg_1" } } }] },
    ],
  },
  {
    name: "text_reference_reasoning_model_after_reasoning_item",
    options: { store: true, isReasoningModel: true, hasPreviousResponseId: false, systemMessageMode: "system" },
    prompt: [
      user,
      {
        role: "assistant",
        content: [
          { type: "reasoning", text: "", providerOptions: { openai: { itemId: "rs_1" } } },
          { type: "text", text: "ok", providerOptions: { openai: { itemId: "msg_1" } } },
        ],
      },
    ],
  },
  {
    name: "mixed_task_and_plain_calls_in_one_step",
    options: { store: true, isReasoningModel: false, hasPreviousResponseId: false, systemMessageMode: "system" },
    prompt: [
      user,
      {
        role: "assistant",
        content: [
          { type: "text", text: "working", providerOptions: { openai: { itemId: "msg_1" } } },
          call("call_1", "task_write", { tasks: [] }, "fc_1"),
          call("call_2", "read_file", { path: "a" }, "fc_2"),
        ],
      },
      {
        role: "tool",
        content: [
          result("call_1", "task_write", { type: "json", value: { content: "Tasks updated" } }),
          result("call_2", "read_file", { type: "text", value: "file body" }),
        ],
      },
    ],
  },
  {
    name: "scalar_result_cache_breakpoint_on_output",
    options: { store: true, isReasoningModel: false, hasPreviousResponseId: false, systemMessageMode: "system" },
    prompt: [
      user,
      { role: "assistant", content: [call("call_1", "task_check", {}, "fc_1")] },
      {
        role: "tool",
        content: [
          result("call_1", "task_check", { type: "text", value: "done", providerOptions: { openai: { promptCacheBreakpoint: bp } } }),
        ],
      },
    ],
  },
  {
    name: "scalar_result_cache_breakpoint_falls_back_to_result",
    options: { store: true, isReasoningModel: false, hasPreviousResponseId: false, systemMessageMode: "system" },
    prompt: [
      user,
      { role: "assistant", content: [call("call_1", "task_check", {}, "fc_1")] },
      {
        role: "tool",
        content: [
          result("call_1", "task_check", { type: "json", value: { ok: true } }, { openai: { promptCacheBreakpoint: bp } }),
        ],
      },
    ],
  },
  {
    name: "content_result_cache_breakpoint_per_item",
    options: { store: true, isReasoningModel: false, hasPreviousResponseId: false, systemMessageMode: "system" },
    prompt: [
      user,
      { role: "assistant", content: [call("call_1", "task_check", {}, "fc_1")] },
      {
        role: "tool",
        content: [
          result("call_1", "task_check", {
            type: "content",
            value: [
              { type: "text", text: "a", providerOptions: { openai: { promptCacheBreakpoint: bp } } },
              { type: "text", text: "b" },
            ],
          }),
        ],
      },
    ],
  },
  {
    name: "parallel_group_collapses_with_previous_response_id",
    options: { store: true, isReasoningModel: false, hasPreviousResponseId: true, systemMessageMode: "system" },
    prompt: [
      user,
      {
        role: "assistant",
        content: [
          call("call_a", "multi", { calls: 2 }, "fc_a", pc(0, 2)),
          call("call_b", "multi", { calls: 2 }, "fc_b", pc(1, 2)),
        ],
      },
      {
        role: "tool",
        content: [
          result("call_a", "multi", { type: "text", value: "r0" }, pc(0, 2)),
          result("call_b", "multi", { type: "text", value: "r1" }, pc(1, 2)),
        ],
      },
    ],
  },
  {
    name: "parallel_group_stays_split_without_previous_response_id",
    options: { store: true, isReasoningModel: false, hasPreviousResponseId: false, systemMessageMode: "system" },
    prompt: [
      user,
      {
        role: "assistant",
        content: [
          call("call_a", "multi", { calls: 2 }, "fc_a", pc(0, 2)),
          call("call_b", "multi", { calls: 2 }, "fc_b", pc(1, 2)),
        ],
      },
      {
        role: "tool",
        content: [
          result("call_a", "multi", { type: "text", value: "r0" }, pc(0, 2)),
          result("call_b", "multi", { type: "text", value: "r1" }, pc(1, 2)),
        ],
      },
    ],
  },
  {
    name: "parallel_group_with_cache_breakpoint_on_second_result",
    options: { store: true, isReasoningModel: false, hasPreviousResponseId: true, systemMessageMode: "system" },
    prompt: [
      user,
      {
        role: "assistant",
        content: [
          call("call_a", "multi", { calls: 2 }, "fc_a", pc(0, 2)),
          call("call_b", "multi", { calls: 2 }, "fc_b", pc(1, 2)),
        ],
      },
      {
        role: "tool",
        content: [
          result("call_a", "multi", { type: "text", value: "r0" }, pc(0, 2)),
          result("call_b", "multi", { type: "text", value: "r1", providerOptions: { openai: { promptCacheBreakpoint: bp } } }, pc(1, 2)),
        ],
      },
    ],
  },
  {
    name: "system message as developer role",
    options: { store: true, isReasoningModel: true, hasPreviousResponseId: false, systemMessageMode: "developer" },
    prompt: [
      { role: "system", content: "be terse" },
      user,
    ],
  },
  {
    name: "system message removed for model with warning",
    options: { store: true, isReasoningModel: false, hasPreviousResponseId: false, systemMessageMode: "remove" },
    prompt: [
      { role: "system", content: "be terse" },
      user,
    ],
  },
  {
    name: "user files: image url, image reference, inline image with breakpoint, file id",
    options: { store: true, isReasoningModel: false, hasPreviousResponseId: false, systemMessageMode: "system" },
    prompt: [
      {
        role: "user",
        content: [
          { type: "file", mediaType: "image/png", data: { type: "url", url: "https://example.test/a.png" }, providerOptions: { openai: { imageDetail: "high" } } },
          { type: "file", mediaType: "image/jpeg", data: { type: "reference", reference: { openai: "file-img1" } } },
          { type: "file", mediaType: "image/png", data: { type: "data", data: "iVBORw0KGgo=" }, providerOptions: { openai: { promptCacheBreakpoint: bp } } },
          { type: "file", mediaType: "application/pdf", data: { type: "data", data: "file-pdf1" } },
        ],
      },
    ],
  },
  {
    name: "user files: inline pdf defaults filename by index, pdf url, pdf reference ignores filename",
    options: { store: true, isReasoningModel: false, hasPreviousResponseId: false, systemMessageMode: "system" },
    prompt: [
      {
        role: "user",
        content: [
          { type: "text", text: "read" },
          { type: "file", mediaType: "application/pdf", data: { type: "data", data: "JVBERi0=" } },
          { type: "file", mediaType: "application/pdf", data: { type: "url", url: "https://example.test/b.pdf" } },
          { type: "file", mediaType: "application/pdf", data: { type: "reference", reference: { openai: "file-pdf2" } }, filename: "named.pdf" },
        ],
      },
    ],
  },
  {
    name: "tool approval responses dedupe across messages with item reference",
    options: { store: true, isReasoningModel: false, hasPreviousResponseId: false, systemMessageMode: "system" },
    prompt: [
      user,
      { role: "tool", content: [{ type: "tool-approval-response", approvalId: "mcpr_1", approved: true }] },
      {
        role: "tool",
        content: [
          { type: "tool-approval-response", approvalId: "mcpr_1", approved: true },
          { type: "tool-approval-response", approvalId: "mcpr_2", approved: false },
        ],
      },
    ],
  },
  {
    name: "tool approval response with previous response id has no item reference",
    options: { store: true, isReasoningModel: false, hasPreviousResponseId: true, systemMessageMode: "system" },
    prompt: [{ role: "tool", content: [{ type: "tool-approval-response", approvalId: "mcpr_3", approved: true }] }],
  },
];

const out = [];
for (const c of cases) {
  const { input, warnings } = await convertToOpenAIResponsesInput({
    prompt: c.prompt,
    toolNameMapping: { toProviderToolName: (name) => name, toCustomToolName: (name) => name },
    systemMessageMode: c.options.systemMessageMode,
    providerOptionsName: "openai",
    explicitMessageItemType: false,
    fileIdPrefixes: ["file-"],
    store: c.options.store,
    isReasoningModel: c.options.isReasoningModel,
    hasConversation: false,
    hasPreviousResponseId: c.options.hasPreviousResponseId,
  });
  out.push({ name: c.name, options: c.options, prompt: c.prompt, input, warnings: warnings.map((w) => w.message ?? w.type) });
}
for (const row of out) process.stdout.write(JSON.stringify(row) + "\n");
