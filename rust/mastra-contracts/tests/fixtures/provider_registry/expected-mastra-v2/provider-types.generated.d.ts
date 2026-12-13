/**
 * THIS FILE IS AUTO-GENERATED - DO NOT EDIT
 * Generated from model gateway providers
 */

/**
 * Provider models mapping type
 * This is derived from the JSON data and provides type-safe access
 */
export type ProviderModelsMap = {
  readonly '10': readonly ['t1'];
  readonly zeta: readonly ['10', '2', 'z-model-a', 'z-model-b'];
  readonly openai: readonly ['gpt-x'];
  readonly google: readonly ['g1'];
  readonly moonshotai: readonly [];
  readonly compat2: readonly ['m'];
  readonly dup: readonly ['a', 'm'];
  readonly 'scalar-models': readonly [];
  readonly wide: readonly [
    'wide-model-alpha-000001',
    'wide-model-bravo-000002',
    'wide-model-charlie-00003',
    'wide-model-delta-0000004',
    'wide-model-echo-00000005',
  ];
  readonly netlify: readonly ['anthropic/claude-a', 'anthropic/claude-x', 'netlify/nl', 'openai/gpt-x', 'openai/gpt-y'];
  readonly mastra: readonly [
    'Alpha/Upper',
    'anthropic/claude-sonnet',
    'dup/one',
    'dup/one',
    'openai/gpt-4o-mini',
    'zeta/last-model',
  ];
};

/**
 * Union type of all registered provider IDs
 */
export type Provider = keyof ProviderModelsMap;

/**
 * Provider models mapping interface
 */
export interface ProviderModels {
  [key: string]: string[];
}

/**
 * OpenAI-compatible model ID type
 * Dynamically derived from ProviderModelsMap
 * Full provider/model paths (e.g., "openai/gpt-4o", "anthropic/claude-3-5-sonnet-20241022")
 */
export type ModelRouterModelId =
  | {
      [P in Provider]: `${P}/${ProviderModelsMap[P][number]}`;
    }[Provider]
  | `mastra/${ProviderModelsMap['openrouter'][number]}`
  | (string & {});

/**
 * Extract the model part from a ModelRouterModelId for a specific provider
 * Dynamically derived from ProviderModelsMap
 * Example: ModelForProvider<'openai'> = 'gpt-4o' | 'gpt-4-turbo' | ...
 */
export type ModelForProvider<P extends Provider> = ProviderModelsMap[P][number];
