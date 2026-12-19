use serde_json::{Map, Value, json};

const CAPABILITY_KEYS: [&str; 4] = ["attachment", "temperature", "structuredOutput", "reasoning"];

pub fn capability_file_name(provider: &str) -> String {
    let mut name = super::render::encode_bytes(provider);
    name.push_str(".json");
    name
}

pub fn registry_json(
    providers: &Map<String, Value>,
    models: Option<&Map<String, Value>>,
) -> Result<String, serde_json::Error> {
    let mut root = Map::new();
    root.insert("providers".to_owned(), Value::Object(providers.clone()));
    if let Some(models) = models {
        root.insert("models".to_owned(), Value::Object(models.clone()));
    }
    root.insert("version".to_owned(), json!("1.0.0"));
    serde_json::to_string_pretty(&Value::Object(root))
}

pub fn capability_files(
    attachment: &Map<String, Value>,
    temperature: &Map<String, Value>,
    structured_output: &Map<String, Value>,
    reasoning: &Map<String, Value>,
) -> Result<Vec<(String, String)>, serde_json::Error> {
    let maps: [&Map<String, Value>; 4] = [attachment, temperature, structured_output, reasoning];
    let mut providers: Vec<&str> = Vec::new();
    for map in maps {
        for provider in map.keys() {
            if !providers.contains(&provider.as_str()) {
                providers.push(provider);
            }
        }
    }
    providers
        .into_iter()
        .map(|provider| {
            let mut data = Map::new();
            for (key, map) in CAPABILITY_KEYS.iter().zip(maps) {
                if let Some(value) = map.get(provider) {
                    data.insert((*key).to_owned(), value.clone());
                }
            }
            Ok((
                capability_file_name(provider),
                serde_json::to_string_pretty(&Value::Object(data))?,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::generate_types_content;
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn capability_file_name_percent_encodes_like_encode_uri_component() {
        assert_eq!(capability_file_name("openai"), "openai.json");
        assert_eq!(capability_file_name("moonshotai/x"), "moonshotai%2Fx.json");
        assert_eq!(capability_file_name("a b~(c)!*'"), "a%20b~(c)!*'.json");
    }

    #[test]
    fn types_content_matches_original_generator_bytes() {
        let models = vec![
            (
                "openai".to_owned(),
                vec!["gpt-4o".to_owned(), "gpt-4o-mini".to_owned()],
            ),
            ("my-provider".to_owned(), vec!["a".to_owned()]),
            (
                "moonshotai/x".to_owned(),
                vec!["m1".to_owned(), "m2".to_owned()],
            ),
            (
                "long-provider".to_owned(),
                (0..12).map(|i| format!("model-number-{i}")).collect(),
            ),
        ];
        let digest = Sha256::digest(generate_types_content(&models));
        assert_eq!(
            format!("{digest:x}"),
            include_str!("../provider_registry_golden/provider-types.sha256").trim_end()
        );
    }

    fn oracle_providers() -> Map<String, Value> {
        json!({
            "openai": {"name": "OpenAI", "models": ["gpt-4o", "gpt-4o-mini"], "gateway": "models.dev", "url": "https://api.openai.com/v1"},
            "my-provider": {"name": "Mine", "models": ["a"], "gateway": "netlify"},
            "moonshotai/x": {"name": "X", "models": ["m1", "m2"], "gateway": "models.dev"},
            "long-provider": {"name": "Long", "models": (0..12).map(|i| format!("model-number-{i}")).collect::<Vec<_>>(), "gateway": "models.dev"}
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    }

    fn oracle_models() -> Map<String, Value> {
        json!({
            "openai": ["gpt-4o", "gpt-4o-mini"],
            "my-provider": ["a"],
            "moonshotai/x": ["m1", "m2"],
            "long-provider": (0..12).map(|i| format!("model-number-{i}")).collect::<Vec<_>>()
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    }

    #[test]
    fn registry_json_matches_original_writer_bytes() {
        let rendered = registry_json(&oracle_providers(), Some(&oracle_models()));
        assert_eq!(
            rendered.ok().as_deref(),
            Some(include_str!(
                "../provider_registry_golden/provider-registry.json"
            ))
        );
    }

    #[test]
    fn capability_files_match_original_writer_bytes() {
        let att = json!({"openai": ["gpt-4o"]})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let temp = json!({"moonshotai/x": ["m1"]})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let so = Map::new();
        let rsn = json!({"openai": {"gpt-4o": [{"id": "low"}, {"id": "high"}]}})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let files = capability_files(&att, &temp, &so, &rsn).unwrap_or_default();
        let openai = files
            .iter()
            .find(|(name, _)| name == "openai.json")
            .map(|(_, c)| c.as_str());
        let moon = files
            .iter()
            .find(|(name, _)| name == "moonshotai%2Fx.json")
            .map(|(_, c)| c.as_str());
        assert_eq!(
            openai,
            Some(include_str!(
                "../provider_registry_golden/capability-openai.json"
            ))
        );
        assert_eq!(
            moon,
            Some(include_str!(
                "../provider_registry_golden/capability-temperature.json"
            ))
        );
        assert_eq!(files.len(), 2);
    }
}
