use crate::memory::om::thresholds::{
    Threshold, get_max_threshold, resolve_activation_ratio, resolve_block_after,
    resolve_retention_floor,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReflectionOptions {
    pub observation_tokens: Threshold,
    pub buffer_activation: f64,
    pub block_after: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReflectConfig {
    pub observation_threshold: f64,
    pub activation_ratio: f64,
    pub retention_floor: f64,
    pub block_after_tokens: Option<f64>,
}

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

pub const FACTORY_REFLECTION: ReflectionOptions = ReflectionOptions {
    observation_tokens: Threshold::Fixed(40_000.0),
    buffer_activation: 0.5,
    block_after: 1.1,
};

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn dumped_reflection_block() -> Result<serde_json::Value, serde_json::Error> {
        let dump: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/observation/fixtures/scarlett-factory-om-config.json"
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
