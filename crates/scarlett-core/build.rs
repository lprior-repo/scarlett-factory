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

fn main() {
    let source = "assets/factory-provider-registry.yaml";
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
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap_or_else(|| {
        panic!("Cargo did not provide OUT_DIR");
    }));
    fs::write(out.join("factory-provider-registry.json"), encoded).unwrap_or_else(|error| {
        panic!("failed to write generated provider registry: {error}");
    });
}
