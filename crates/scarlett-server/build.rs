use std::{env, fs, path::PathBuf};

use saphyr::{LoadableYamlNode, Yaml};

fn json_value(node: &Yaml<'_>) -> Result<serde_json::Value, String> {
    match node {
        Yaml::Value(value) if value.is_null() => Ok(serde_json::Value::Null),
        Yaml::Value(value) if value.is_boolean() => value
            .as_bool()
            .map(serde_json::Value::Bool)
            .ok_or_else(|| "invalid boolean".to_owned()),
        Yaml::Value(value) if value.is_integer() => value
            .as_integer()
            .map(serde_json::Number::from)
            .map(serde_json::Value::Number)
            .ok_or_else(|| "integer is out of range".to_owned()),
        Yaml::Value(value) if value.is_floating_point() => value
            .as_floating_point()
            .and_then(serde_json::Number::from_f64)
            .map(serde_json::Value::Number)
            .ok_or_else(|| "invalid floating point number".to_owned()),
        Yaml::Value(value) if value.is_string() => value
            .as_str()
            .map(|value| serde_json::Value::String(value.to_owned()))
            .ok_or_else(|| "invalid string".to_owned()),
        Yaml::Sequence(values) => values
            .iter()
            .map(json_value)
            .collect::<Result<Vec<_>, _>>()
            .map(serde_json::Value::Array),
        Yaml::Mapping(values) => values
            .iter()
            .map(|(key, value)| {
                let key = key
                    .as_str()
                    .ok_or_else(|| "JSON object keys must be strings".to_owned())?;
                Ok((key.to_owned(), json_value(value)?))
            })
            .collect::<Result<serde_json::Map<_, _>, String>>()
            .map(serde_json::Value::Object),
        Yaml::Tagged(_, value) => json_value(value),
        Yaml::Alias(_) => Err("YAML aliases are unsupported in embedded assets".to_owned()),
        Yaml::Value(_) | Yaml::Representation(..) | Yaml::BadValue => {
            Err("invalid or unresolved YAML value".to_owned())
        }
    }
}

fn compile_asset(source: &str, output: &str) {
    println!("cargo:rerun-if-changed={source}");
    let text = fs::read_to_string(source).unwrap_or_else(|error| {
        panic!("failed to read YAML asset {source}: {error}");
    });
    let documents = Yaml::load_from_str(&text).unwrap_or_else(|error| {
        panic!("invalid YAML asset {source}: {error}");
    });
    if documents.len() != 1 {
        panic!("YAML asset {source} must contain exactly one document");
    }
    let value = json_value(&documents[0]).unwrap_or_else(|error| {
        panic!("invalid JSON-compatible value in {source}: {error}");
    });
    let encoded = serde_json::to_vec(&value).unwrap_or_else(|error| {
        panic!("failed to encode YAML asset {source} as JSON: {error}");
    });
    fs::write(output, encoded).unwrap_or_else(|error| {
        panic!("failed to write generated asset {output}: {error}");
    });
}

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap_or_else(|| {
        panic!("Cargo did not provide OUT_DIR");
    }));
    for (source, output) in [
        (
            "assets/factory-model-reasoning-registry.yaml",
            "factory-model-reasoning-registry.json",
        ),
        (
            "assets/factory-scarlett-api-schema.yaml",
            "factory-scarlett-api-schema.json",
        ),
        (
            "assets/factory-scarlett-api-scores-registry.yaml",
            "factory-scarlett-api-scores-registry.json",
        ),
        (
            "assets/factory-scarlett-api-providers.snapshot.yaml",
            "factory-scarlett-api-providers.snapshot.json",
        ),
        (
            "assets/factory-scarlett-api-builder-infrastructure.yaml",
            "factory-scarlett-api-builder-infrastructure.json",
        ),
        (
            "assets/factory-scarlett-api-builder-actions.yaml",
            "factory-scarlett-api-builder-actions.json",
        ),
        (
            "assets/factory-scarlett-builder-graphs.yaml",
            "factory-scarlett-builder-graphs.json",
        ),
        ("assets/factory-openapi.yaml", "factory-openapi.json"),
        ("assets/fabro-api.yaml", "fabro-api.json"),
        (
            "assets/provider-registry-test-fixture.yaml",
            "provider-registry-test-fixture.json",
        ),
        (
            "assets/memory-observer-config.yaml",
            "memory-observer-config.json",
        ),
    ] {
        compile_asset(source, out.join(output).to_string_lossy().as_ref());
    }
}
