/**
 * THIS FILE IS AUTO-GENERATED - DO NOT EDIT
 * Generated from model gateway providers
 */

/**
 * Provider models mapping type
 * This is derived from the JSON data and provides type-safe access
 */
export type ProviderModelsMap = {
  readonly openai: readonly ['gpt-4o', 'gpt-4o-mini'];
  readonly 'my-provider': readonly ['a'];
  readonly 'moonshotai/x': readonly ['m1', 'm2'];
  readonly 'long-provider': readonly [
    'model-number-0',
    'model-number-1',
    'model-number-2',
    'model-number-3',
    'model-number-4',
    'model-number-5',
    'model-number-6',
    'model-number-7',
    'model-number-8',
    'model-number-9',
    'model-number-10',
    'model-number-11',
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
