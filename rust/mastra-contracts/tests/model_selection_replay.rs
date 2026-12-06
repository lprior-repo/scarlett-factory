use mastra_contracts::model_selection::{
    CredentialScope, ModelContext, ProjectModelScope, StoredModelSelection,
    parse_stored_model_selection, resolve_model_selection,
};
use serde_json::{Value, json};

// Rust Anything recordings of the installed Factory contract and project domain.
#[test]
fn native_model_choices_match_the_shipped_factory() -> Result<(), Box<dyn std::error::Error>> {
    let undefined = json!({"$undefined": true});
    let mut counts = (0, 0, 0);
    for (index, line) in include_str!("../parity/model_selection.jsonl")
        .lines()
        .enumerate()
    {
        let case: Value = serde_json::from_str(line)?;
        let args = case["args"].as_array().ok_or("expected arguments")?;
        let actual = match case["fn"].as_str() {
            Some("parseStoredModelSelection") => {
                counts.0 += 1;
                let selection = args.first().and_then(parse_stored_model_selection);
                match selection {
                    Some(StoredModelSelection::DefaultPack) => json!({"kind": "default"}),
                    Some(StoredModelSelection::NamedPack(id)) => {
                        json!({"kind": "pack", "packId": id})
                    }
                    Some(StoredModelSelection::SingleModel) => json!({"kind": "model"}),
                    None => undefined.clone(),
                }
            }
            Some("resolveModelSelection") => {
                counts.1 += 1;
                let set = args.first().ok_or("expected pack set")?;
                let packs = set["modelPacks"].as_array().ok_or("expected packs")?;
                let stored = args.get(1).and_then(parse_stored_model_selection);
                let id = args.get(2).and_then(Value::as_str);
                let actual =
                    resolve_model_selection(packs, set["defaultModelPackId"].as_str(), stored, id);
                assert_eq!(
                    actual.unwrap_or(&undefined),
                    &case["ok"],
                    "case {index}: {line}"
                );
                continue;
            }
            Some("effectiveModelScope") => {
                counts.2 += 1;
                let scope = match args.first().and_then(Value::as_str) {
                    Some("factory") => ProjectModelScope::Factory,
                    Some("user") => ProjectModelScope::User,
                    Some("hybrid") => ProjectModelScope::Hybrid,
                    _ => return Err("unexpected project scope".into()),
                };
                let context = match args.get(1).and_then(Value::as_str) {
                    Some("run") => ModelContext::WorkItemRun,
                    Some("session") => ModelContext::InteractiveSession,
                    _ => return Err("unexpected model context".into()),
                };
                match scope.effective(context) {
                    CredentialScope::Factory => json!("factory"),
                    CredentialScope::User => json!("user"),
                }
            }
            _ => return Err("unexpected original export".into()),
        };
        assert_eq!(actual, case["ok"], "case {index}: {line}");
    }
    assert_eq!(counts, (15, 488, 6));
    Ok(())
}
