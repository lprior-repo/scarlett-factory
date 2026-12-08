//! Resolved reflection config. Port of the `reflection` block that `@mastra/memory` builds from
//! the Memory `observationalMemory` option (`dist/src-CHDmfrJu.js:41576-41640`) and resolves with
//! the threshold helpers in `mastra_memory::om::thresholds`.
//!
//! The values Scarlett's Factory sets come from the runtime dump in
//! `tests/fixtures/scarlett-factory-om-config.json`. That dump is the contract: `ReflectConfig`
//! for the Factory reflection block must equal it.

use mastra_memory::om::thresholds::{
    Threshold, get_max_threshold, resolve_activation_ratio, resolve_block_after,
    resolve_retention_floor,
};

/// The reflection block as Scarlett's Factory configures it: `observationTokens: 40000`,
/// `bufferActivation: 0.5`, `blockAfter: 1.1`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReflectionOptions {
    pub observation_tokens: Threshold,
    pub buffer_activation: f64,
    pub block_after: f64,
}

/// `ReflectConfig` resolved against the observation threshold. Field names follow the dist's
/// resolved reflection options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReflectConfig {
    /// Maximum tokens of the observation log, `getMaxThreshold(observationTokens)`.
    pub observation_threshold: f64,
    /// Ratio in `[0, 1]` at which buffered reflection activates.
    pub activation_ratio: f64,
    /// Tokens kept after a reflection, `resolveRetentionFloor`.
    pub retention_floor: f64,
    /// Blocking threshold, `resolveBlockAfter`. `None` only when `block_after` is absent.
    pub block_after_tokens: Option<f64>,
}

/// Resolves the reflection block exactly as the dist does, from the raw options.
pub fn resolve_reflect_config(options: ReflectionOptions) -> ReflectConfig {
    let observation_threshold = get_max_threshold(options.observation_tokens);
    ReflectConfig {
        observation_threshold,
        activation_ratio: resolve_activation_ratio(
            options.buffer_activation,
            observation_threshold,
        ),
        retention_floor: resolve_retention_floor(options.buffer_activation, observation_threshold),
        block_after_tokens: resolve_block_after(
            Some(options.block_after),
            options.observation_tokens,
        ),
    }
}

/// Scarlett Factory's reflection options, from `src/mastra/index.ts` as resolved in the runtime
/// dump (`reflection.observationTokens`, `reflection.bufferActivation`, `reflection.blockAfter`).
pub const FACTORY_REFLECTION: ReflectionOptions = ReflectionOptions {
    observation_tokens: Threshold::Fixed(40_000.0),
    buffer_activation: 0.5,
    block_after: 1.1,
};

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The reflection block from the committed runtime dump of the original.
    fn dumped_reflection_block() -> Result<serde_json::Value, serde_json::Error> {
        let dump: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/scarlett-factory-om-config.json"
        ))?;
        Ok(dump[0]["observationalMemory"]["reflection"].clone())
    }

    #[test]
    fn factory_reflection_options_match_the_runtime_dump() -> TestResult {
        let block = dumped_reflection_block()?;
        assert_eq!(block["observationTokens"], 40_000);
        assert_eq!(
            FACTORY_REFLECTION.observation_tokens,
            Threshold::Fixed(40_000.0)
        );
        let buffer_activation = block["bufferActivation"]
            .as_f64()
            .ok_or("bufferActivation")?;
        let block_after = block["blockAfter"].as_f64().ok_or("blockAfter")?;
        assert_eq!(FACTORY_REFLECTION.buffer_activation, buffer_activation);
        assert_eq!(FACTORY_REFLECTION.block_after, block_after);
        Ok(())
    }

    #[test]
    fn factory_reflection_resolves_to_the_dumped_thresholds() {
        let resolved = resolve_reflect_config(FACTORY_REFLECTION);
        assert_eq!(resolved.observation_threshold, 40_000.0);
        assert_eq!(resolved.activation_ratio, 0.5);
        assert_eq!(resolved.retention_floor, 20_000.0);
        assert_eq!(resolved.block_after_tokens, Some(44_000.0));
    }
}
