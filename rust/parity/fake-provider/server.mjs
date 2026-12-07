import { createHash } from 'node:crypto';
import { appendFileSync } from 'node:fs';
import { createServer } from 'node:http';

const PORT = Number(process.env.FAKE_PROVIDER_PORT ?? '4131');
const LOG = process.env.FAKE_PROVIDER_LOG;
const MAX_BODY = 4 * 1024 * 1024;
const CREATED_AT = 1_700_000_000;

function digest(value) {
  return createHash('sha256').update(value).digest('hex').slice(0, 20);
}
function canonicalJson(value) {
  if (Array.isArray(value)) return `[${value.map(canonicalJson).join(',')}]`;
  if (value && typeof value === 'object') {
    return `{${Object.keys(value).sort().map((key) => `${JSON.stringify(key)}:${canonicalJson(value[key])}`).join(',')}}`;
  }
  return JSON.stringify(value);
}

// Deterministic structured output: a json_schema text format yields a JSON value
// that satisfies the schema (one element per array, strings name their path).
// A `[schema-invalid]` marker in the prompt keeps the plain oracle text instead.
function schemaValue(schema, path) {
  if (schema?.type === 'object') {
    const value = {};
    for (const [key, child] of Object.entries(schema.properties ?? {})) {
      value[key] = schemaValue(child, path ? `${path}.${key}` : key);
    }
    return value;
  }
  if (schema?.type === 'array') {
    return [schemaValue(schema.items ?? {}, `${path}[0]`)];
  }
  if (schema?.type === 'number' || schema?.type === 'integer') return 1;
  if (schema?.type === 'boolean') return true;
  return `oracle:${path}`;
}

// Raw model text per marker, so the oracle can exercise the structured-output text parser.
const RAW_OUTPUTS = [
  ['[raw-prose]', 'Here are the items:\n{"items":[{"input":"refund a duplicate charge","groundTruth":"refunded"}]}\nLet me know if you need more.'],
  ['[raw-fenced]', '```json\n{"items":[{"input":"fenced input"}]}\n```'],
  ['[raw-two-objects]', '{"items":[]} then {"items":[{"input":"second object"}]}'],
  ['[raw-truncated]', '{"items":[{"input":"cut off mid'],
  ['[raw-wrong-type]', '{"items":"not an array"}'],
  ['[raw-nested]', '{"items":[{"input":5}]}'],
  ['[raw-extra-keys]', '{"items":[{"input":"extra keys","unexpected":true}],"note":"ignored"}'],
];

const SCHEMA_PROMPT = 'Return JSON that conforms to the following schema: ';

// Mastra's DeepSeek model sends `json_object` and injects the schema into a leading system message.
function requestSchema(request) {
  if (request.generationConfig?.responseSchema) return request.generationConfig.responseSchema;
  if (request.text?.format?.type === 'json_schema') return request.text.format.schema;
  if (request.output_config?.format?.type === 'json_schema') return request.output_config.format.schema;
  const jsonTool = request.tools?.find((tool) => tool?.name === 'json' && tool.input_schema);
  if (jsonTool && request.tool_choice?.name === 'json') return jsonTool.input_schema;
  if (request.response_format?.type === 'json_schema') return request.response_format.json_schema?.schema;
  if (request.response_format?.type !== 'json_object') return undefined;
  const messages = Array.isArray(request.messages) ? request.messages : [];
  const prompt = messages.find((message) => typeof message?.content === 'string' && message.content.startsWith(SCHEMA_PROMPT));
  return prompt ? JSON.parse(prompt.content.slice(SCHEMA_PROMPT.length)) : undefined;
}

function structuredText(request, text) {
  const schema = requestSchema(request);
  if (schema === undefined) return null;
  const raw = RAW_OUTPUTS.find(([marker]) => text.includes(marker));
  if (raw) return raw[1];
  if (text.includes('[schema-invalid]')) return null;
  return JSON.stringify(schemaValue(schema, ''));
}

// Gemini generateContent prompt: the text parts of the last user turn.
function geminiPromptText(request) {
  const contents = Array.isArray(request.contents) ? request.contents : [];
  const lastUser = contents.findLast((content) => content?.role === 'user');
  const parts = Array.isArray(lastUser?.parts) ? lastUser.parts : [];
  return parts.map((part) => typeof part?.text === 'string' ? part.text : '').join('');
}

function responseText(request) {
  const input = request.input;
  const messages = Array.isArray(input) ? input : [];
  const lastUser = messages.findLast((message) => message?.role === 'user');
  const content = lastUser?.content;
  const text = typeof input === 'string'
    ? input
    : typeof content === 'string'
      ? content
      : Array.isArray(content)
        ? content.map((part) => typeof part?.text === 'string' ? part.text : '').join('')
        : '';
  const chatMessages = Array.isArray(request.messages) ? request.messages : [];
  const chatUser = chatMessages.findLast((message) => message?.role === 'user');
  const chatContent = typeof chatUser?.content === 'string'
    ? chatUser.content
    : Array.isArray(chatUser?.content)
      ? chatUser.content.map((part) => typeof part?.text === 'string' ? part.text : '').join('')
      : '';
  return `oracle:${text || chatContent || geminiPromptText(request)}`;
}

function toolCall(request, requestId, text) {
  if (!text.includes('[tool]')) return null;
  const tools = Array.isArray(request.tools) ? request.tools : [];
  const tool = tools.find((candidate) => candidate?.type === 'function' || candidate?.function);
  if (!tool) return null;
  const fn = tool.function ?? tool;
  const name = typeof fn.name === 'string' ? fn.name : 'oracle_tool';
  return {
    id: `call_${requestId}`,
    name,
    arguments: JSON.stringify({ input: text }),
  };
}

function responseObject(request, requestId, text, call) {
  const output = call
    ? [{
        id: `fc_${requestId}`,
        type: 'function_call',
        status: 'completed',
        call_id: call.id,
        name: call.name,
        arguments: call.arguments,
      }]
    : [{
        id: `msg_${requestId}`,
        type: 'message',
        role: 'assistant',
        status: 'completed',
        content: [{ type: 'output_text', text, annotations: [] }],
      }];
  return {
    id: `resp_${requestId}`,
    object: 'response',
    created_at: CREATED_AT,
    status: 'completed',
    model: request.model ?? 'oracle-model',
    output,
    usage: { input_tokens: 4, output_tokens: 2, total_tokens: 6 },
  };
}

function chatCompletion(request, requestId, text, call) {
  const message = call
    ? {
        role: 'assistant',
        content: null,
        tool_calls: [{
          id: call.id,
          type: 'function',
          function: { name: call.name, arguments: call.arguments },
        }],
      }
    : { role: 'assistant', content: text };
  return {
    id: `chatcmpl_${requestId}`,
    object: 'chat.completion',
    created: CREATED_AT,
    model: request.model ?? 'oracle-model',
    choices: [{ index: 0, message, finish_reason: call ? 'tool_calls' : 'stop' }],
    usage: { prompt_tokens: 4, completion_tokens: 2, total_tokens: 6 },
  };
}

// Anthropic Messages API answer: the original sends `output_config.format` json_schema, which
// the model answers as a text block.
function messageObject(request, requestId, text) {
  return {
    id: `msg_${requestId}`,
    type: 'message',
    role: 'assistant',
    model: request.model ?? 'oracle-model',
    content: [{ type: 'text', text }],
    stop_reason: 'end_turn',
    stop_sequence: null,
    usage: { input_tokens: 4, output_tokens: 2 },
  };
}

// Gemini generateContent answer: one candidate whose single text part carries the model text.
function geminiObject(text) {
  return {
    candidates: [{ content: { role: 'model', parts: [{ text }] }, finishReason: 'STOP', index: 0 }],
    usageMetadata: { promptTokenCount: 4, candidatesTokenCount: 2, totalTokenCount: 6 },
  };
}

function sendEvent(response, event) {
  response.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
}

function sendResponsesStream(response, request, requestId, text, call) {
  const responseId = `resp_${requestId}`;
  const messageId = `msg_${requestId}`;
  const fullResponse = responseObject(request, requestId, text, call);
  response.writeHead(200, {
    'content-type': 'text/event-stream',
    'cache-control': 'no-cache',
    connection: 'keep-alive',
  });
  sendEvent(response, { type: 'response.created', response: { id: responseId, created_at: CREATED_AT, model: request.model ?? 'oracle-model' } });
  sendEvent(response, { type: 'response.in_progress', response: { id: responseId, created_at: CREATED_AT, model: request.model ?? 'oracle-model' } });
  if (call) {
    const item = fullResponse.output[0];
    sendEvent(response, { type: 'response.output_item.added', output_index: 0, item: { ...item, status: 'in_progress' } });
    sendEvent(response, { type: 'response.function_call_arguments.delta', item_id: item.id, output_index: 0, call_id: call.id, delta: call.arguments });
    sendEvent(response, { type: 'response.function_call_arguments.done', item_id: item.id, output_index: 0, call_id: call.id, name: call.name, arguments: call.arguments });
    sendEvent(response, { type: 'response.output_item.done', output_index: 0, item });
  } else {
    const item = fullResponse.output[0];
    sendEvent(response, { type: 'response.output_item.added', output_index: 0, item: { id: messageId, type: 'message', role: 'assistant', status: 'in_progress', content: [] } });
    sendEvent(response, { type: 'response.content_part.added', item_id: messageId, output_index: 0, content_index: 0, part: { type: 'output_text', text: '', annotations: [] } });
    sendEvent(response, { type: 'response.output_text.delta', item_id: messageId, output_index: 0, delta: text });
    sendEvent(response, { type: 'response.output_text.done', item_id: messageId, output_index: 0, text });
    sendEvent(response, { type: 'response.content_part.done', item_id: messageId, output_index: 0, content_index: 0, part: { type: 'output_text', text, annotations: [] } });
    sendEvent(response, { type: 'response.output_item.done', output_index: 0, item });
  }
  sendEvent(response, { type: 'response.completed', response: fullResponse });
  response.end('data: [DONE]\n\n');
}

function sendChatStream(response, request, requestId, text, call) {
  const id = `chatcmpl_${requestId}`;
  const base = { id, object: 'chat.completion.chunk', created: CREATED_AT, model: request.model ?? 'oracle-model' };
  response.writeHead(200, {
    'content-type': 'text/event-stream',
    'cache-control': 'no-cache',
    connection: 'keep-alive',
  });
  response.write(`data: ${JSON.stringify({ ...base, choices: [{ index: 0, delta: { role: 'assistant' }, finish_reason: null }] })}\n\n`);
  if (call) {
    response.write(`data: ${JSON.stringify({ ...base, choices: [{ index: 0, delta: { tool_calls: [{ index: 0, id: call.id, type: 'function', function: { name: call.name, arguments: call.arguments } }] }, finish_reason: null }] })}\n\n`);
  } else {
    response.write(`data: ${JSON.stringify({ ...base, choices: [{ index: 0, delta: { content: text }, finish_reason: null }] })}\n\n`);
  }
  response.write(`data: ${JSON.stringify({ ...base, choices: [{ index: 0, delta: {}, finish_reason: call ? 'tool_calls' : 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
}

async function readBody(request) {
  const chunks = [];
  let size = 0;
  for await (const chunk of request) {
    size += chunk.length;
    if (size > MAX_BODY) throw new Error('request body exceeds fake provider limit');
    chunks.push(chunk);
  }
  return Buffer.concat(chunks).toString('utf8');
}

const server = createServer(async (request, response) => {
  if (request.method === 'GET' && request.url === '/health') {
    response.writeHead(200, { 'content-type': 'application/json' }).end('{"ready":true}');
    return;
  }
  let raw;
  let body;
  try {
    raw = await readBody(request);
    body = JSON.parse(raw);
  } catch (error) {
    response.writeHead(400, { 'content-type': 'application/json' }).end(JSON.stringify({ error: String(error) }));
    return;
  }
  const path = new URL(request.url ?? '/', 'http://127.0.0.1').pathname;
  const requestId = digest(`${path}\n${canonicalJson(body)}`);
  if (LOG) appendFileSync(LOG, `${JSON.stringify({ method: request.method, path, headers: request.headers, body })}\n`);
  const text = structuredText(body, responseText(body)) ?? responseText(body);
  const call = path.endsWith('/messages') ? null : toolCall(body, requestId, text);
  if (path.endsWith(':generateContent')) {
    response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(geminiObject(text)));
    return;
  }
  if (path.endsWith('/messages')) {
    response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(messageObject(body, requestId, text)));
    return;
  }
  if (path.endsWith('/responses')) {
    if (body.stream === true) {
      sendResponsesStream(response, body, requestId, text, call);
      return;
    }
    response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(responseObject(body, requestId, text, call)));
    return;
  }
  if (path.endsWith('/chat/completions')) {
    if (body.stream === true) {
      sendChatStream(response, body, requestId, text, call);
      return;
    }
    response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(chatCompletion(body, requestId, text, call)));
    return;
  }
  response.writeHead(404, { 'content-type': 'application/json' }).end(JSON.stringify({ error: `unsupported fake-provider path: ${path}` }));
});

server.listen(PORT, '127.0.0.1');
