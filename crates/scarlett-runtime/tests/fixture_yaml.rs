use std::{error::Error, fs, io, path::Path};

use saphyr::{LoadableYamlNode, Yaml};
use serde::de::DeserializeOwned;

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
        Yaml::Alias(_) => Err("YAML aliases are unsupported in fixtures".to_owned()),
        Yaml::Value(_) | Yaml::Representation(..) | Yaml::BadValue => {
            Err("invalid or unresolved YAML value".to_owned())
        }
    }
}

pub(crate) fn read<T: DeserializeOwned>(
    path: impl AsRef<Path>,
) -> Result<T, Box<dyn Error>> {
    let text = fs::read_to_string(path)?;
    let documents = Yaml::load_from_str(&text)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    if documents.len() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "YAML fixture must contain exactly one document",
        )
        .into());
    }
    let value = json_value(&documents[0])
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(serde_json::from_value(value)?)
}
