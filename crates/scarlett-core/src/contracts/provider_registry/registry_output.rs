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
        let content = generate_types_content(&models);
        assert!(
            content.contains(
                "| `agent_api/${ProviderModelsMap['openrouter'][number]}`\n  | (string & {});"
            )
        );
        let digest = Sha256::digest(content);
        assert_eq!(
            format!("{digest:x}"),
            include_str!("../provider_registry_golden/provider-types.sha256").trim_end()
        );
    }
}
