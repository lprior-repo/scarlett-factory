use std::{
    fs, io,
    path::{Path, PathBuf},
};

use saphyr::{LoadableYamlNode, Yaml};
use saphyr_parser::{Event, EventReceiver, Parser};
use thiserror::Error;

#[derive(Default)]
struct AliasReceiver {
    found: bool,
}

impl EventReceiver<'_> for AliasReceiver {
    fn on_event(&mut self, event: Event<'_>) {
        if matches!(event, Event::Alias(_)) {
            self.found = true;
        }
    }
}

#[derive(Debug, Error)]
pub enum AssetError {
    #[error("failed to read YAML asset {}: {error}", .asset.display())]
    Read {
        asset: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("invalid YAML asset {}: {message}", .asset.display())]
    Parse { asset: PathBuf, message: String },
    #[error("YAML aliases are unsupported in embedded assets: {}", .asset.display())]
    Alias { asset: PathBuf },
    #[error("YAML asset {} must contain exactly one document, found {found}", .asset.display())]
    DocumentCount { asset: PathBuf, found: usize },
    #[error("invalid JSON-compatible value in {}: {message}", .asset.display())]
    Conversion { asset: PathBuf, message: String },
    #[error("failed to encode YAML asset {} as JSON: {error}", .asset.display())]
    Encode {
        asset: PathBuf,
        #[source]
        error: serde_json::Error,
    },
    #[error("failed to write generated asset for {}: {error}", .asset.display())]
    Write {
        asset: PathBuf,
        #[source]
        error: io::Error,
    },
}

pub fn compile_asset(
    source: impl AsRef<Path>,
    output: impl AsRef<Path>,
) -> Result<(), AssetError> {
    let source = source.as_ref();
    let asset = || source.to_owned();
    let text = fs::read_to_string(source).map_err(|error| AssetError::Read {
        asset: asset(),
        error,
    })?;
    let mut parser = Parser::new_from_str(&text);
    let mut aliases = AliasReceiver::default();
    parser.load(&mut aliases, true).map_err(|error| AssetError::Parse {
        asset: asset(),
        message: error.to_string(),
    })?;
    if aliases.found {
        return Err(AssetError::Alias { asset: asset() });
    }
    let documents = Yaml::load_from_str(&text).map_err(|error| AssetError::Parse {
        asset: asset(),
        message: error.to_string(),
    })?;
    if documents.len() != 1 {
        return Err(AssetError::DocumentCount {
            asset: asset(),
            found: documents.len(),
        });
    }
    let document = documents.first().ok_or_else(|| AssetError::DocumentCount {
        asset: asset(),
        found: 0,
    })?;
    let value = json_value(document).map_err(|message| AssetError::Conversion {
        asset: asset(),
        message,
    })?;
    let encoded = serde_json::to_vec(&value).map_err(|error| AssetError::Encode {
        asset: asset(),
        error,
    })?;
    fs::write(output, encoded).map_err(|error| AssetError::Write {
        asset: asset(),
        error,
    })
}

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

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf, time::{SystemTime, UNIX_EPOCH}};

    use serde_json::json;

    use super::compile_asset;

    struct Scratch {
        root: PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let root = std::env::temp_dir().join(format!(
                "scarlett-build-assets-{}-{nonce}",
                std::process::id()
            ));
            fs::create_dir_all(&root).expect("create scratch directory");
            Self { root }
        }

        fn compile(&self, yaml: &str) -> Result<serde_json::Value, String> {
            let source = self.root.join("asset.yaml");
            let output = self.root.join("asset.json");
            fs::write(&source, yaml).expect("write YAML fixture");
            match compile_asset(&source, &output) {
                Ok(()) => fs::read(&output)
                    .map_err(|error| error.to_string())
                    .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|error| error.to_string())),
                Err(error) => Err(error.to_string()),
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn rejects_aliases() {
        let scratch = Scratch::new();
        let error = scratch.compile("base: &base value\ncopy: *base\n").expect_err("alias must fail");
        assert!(error.contains("asset.yaml"));
        assert!(error.contains("YAML aliases are unsupported"));
    }

    #[test]
    fn rejects_non_string_keys() {
        let scratch = Scratch::new();
        let error = scratch.compile("1: value\n").expect_err("numeric key must fail");
        assert!(error.contains("asset.yaml"));
        assert!(error.contains("JSON object keys must be strings"));
    }

    #[test]
    fn rejects_multiple_documents() {
        let scratch = Scratch::new();
        let error = scratch.compile("---\none\n---\ntwo\n").expect_err("multiple documents must fail");
        assert!(error.contains("asset.yaml"));
        assert!(error.contains("exactly one document"));
    }

    #[test]
    fn names_missing_file() {
        let scratch = Scratch::new();
        let source = scratch.root.join("missing.yaml");
        let error = compile_asset(&source, scratch.root.join("missing.json"))
            .expect_err("missing file must fail")
            .to_string();
        assert!(error.contains("missing.yaml"));
        assert!(error.contains("failed to read YAML asset"));
    }

    #[test]
    fn converts_scalar_types() {
        let scratch = Scratch::new();
        let value = scratch
            .compile("null_value: null\nbool_value: true\ninteger_value: 42\nfloat_value: 1.5\nstring_value: hello\n")
            .expect("scalar YAML must convert");
        assert_eq!(value, json!({
            "null_value": null,
            "bool_value": true,
            "integer_value": 42,
            "float_value": 1.5,
            "string_value": "hello",
        }));
    }
}
