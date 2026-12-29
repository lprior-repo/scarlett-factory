use scarlett_flow::ids::{ListId, ObjectId};
use scarlett_flow::value::{SlotCell, SlotValue, Taint};
use scarlett_flow::value_store::{ObjectField, ValueStore};
use serde_json::json;

#[test]
fn nested_json_round_trips_through_symbol_and_container_arenas() -> Result<(), String> {
    let input =
        json!({"name":"Ada","enabled":true,"scores":[3,null,{"nested":"value"}],"empty":{}});
    let mut store = ValueStore::new(16 * 1024);
    let cell = store.insert_json(&input)?;
    assert!(cell.is_initialized());
    assert_eq!(cell.taint(), Some(Taint::Clean));
    assert_eq!(store.to_json(&cell), Ok(input));
    assert!(store.used_bytes() > 0);
    Ok(())
}

#[test]
fn empty_json_containers_are_valid_values() -> Result<(), String> {
    let mut store = ValueStore::new(1024);
    let array = store.insert_json(&json!([]))?;
    let object = store.insert_json(&json!({}))?;
    assert_eq!(store.to_json(&array), Ok(json!([])));
    assert_eq!(store.to_json(&object), Ok(json!({})));
    Ok(())
}

#[test]
fn max_bytes_rejection_is_atomic_for_nested_insert() -> Result<(), String> {
    let mut store = ValueStore::new(1);
    assert!(store.insert_json(&json!({"key":["a","b","c"]})).is_err());
    assert_eq!(store.used_bytes(), 0);
    let later = store.insert_json(&json!(null))?;
    assert_eq!(store.to_json(&later), Ok(json!(null)));
    Ok(())
}

#[test]
fn exact_byte_budget_accepts_value_that_fits_and_rejects_next_value() -> Result<(), String> {
    let mut probe = ValueStore::new(usize::MAX);
    let first = probe.insert_json(&json!("payload"))?;
    let charge = probe.used_bytes();
    let mut store = ValueStore::new(charge);
    let accepted = store.insert_json(&json!("payload"))?;
    assert_eq!(store.used_bytes(), charge);
    assert_eq!(store.to_json(&accepted), Ok(json!("payload")));
    assert!(store.insert_json(&json!("payload")).is_err());
    assert_eq!(probe.to_json(&first), Ok(json!("payload")));
    Ok(())
}

#[test]
fn secret_and_derived_cells_cannot_be_serialized() -> Result<(), String> {
    let store = ValueStore::new(1024);
    for taint in [Taint::Secret, Taint::DerivedFromSecret] {
        let error = store
            .to_json(&SlotCell::value(SlotValue::I64(42), taint))
            .expect_err("secret cells must not serialize");
        assert!(error.contains("secret"), "{error}");
    }
    Ok(())
}

#[test]
fn clean_slot_serializes_and_empty_slot_is_rejected() -> Result<(), String> {
    let store = ValueStore::new(1024);
    assert_eq!(
        store.to_json(&SlotCell::value(SlotValue::Bool(true), Taint::Clean)),
        Ok(json!(true))
    );
    assert!(store
        .to_json(&SlotCell::empty())
        .expect_err("empty slots must not serialize")
        .contains("empty"));
    Ok(())
}

#[test]
fn zero_byte_budget_rejects_even_empty_arena_entries() -> Result<(), String> {
    let mut store = ValueStore::new(0);
    assert!(store.insert_json(&json!("")).is_err());
    assert!(store.insert_json(&json!([])).is_err());
    assert!(store.insert_json(&json!({})).is_err());
    assert_eq!(store.used_bytes(), 0);
    Ok(())
}

#[test]
fn nested_taint_in_object_cannot_be_hidden_by_clean_outer_cell() -> Result<(), String> {
    let mut store = ValueStore::new(4096);
    let key = store.insert_symbol("secret")?;
    let inner = store.insert_object(
        vec![ObjectField::with_taint(
            key,
            SlotValue::I64(7),
            Taint::Secret,
        )]
        .into_boxed_slice(),
    )?;
    let error = store
        .to_json(&SlotCell::value(SlotValue::Object(inner), Taint::Clean))
        .expect_err("nested secret must not serialize");
    assert!(error.contains("secret"), "{error}");
    Ok(())
}

#[test]
fn duplicate_object_keys_are_rejected_without_charging_or_storing() -> Result<(), String> {
    let mut store = ValueStore::new(4096);
    let key = store.insert_symbol("duplicate")?;
    let before = store.used_bytes();
    assert!(store
        .insert_object(
            vec![
                ObjectField::clean(key, SlotValue::I64(1)),
                ObjectField::clean(key, SlotValue::I64(2))
            ]
            .into_boxed_slice()
        )
        .is_err());
    assert_eq!(store.used_bytes(), before);
    assert!(store.object(ObjectId::new(0)).is_err());
    Ok(())
}

#[test]
fn forged_self_referential_list_is_rejected_without_charging_or_storing() -> Result<(), String> {
    let mut store = ValueStore::new(4096);
    let before = store.used_bytes();
    let result = store.insert_list(vec![SlotValue::List(ListId::new(0))].into_boxed_slice());
    assert!(
        result.is_err(),
        "forged self-reference must be rejected at insertion"
    );
    assert_eq!(store.used_bytes(), before);
    Ok(())
}

#[test]
fn deep_json_is_rejected_atomically() -> Result<(), String> {
    let mut value = json!(null);
    for _ in 0..300 {
        value = json!([value]);
    }
    let mut store = ValueStore::new(1_000_000);
    assert!(store.insert_json(&value).is_err());
    assert_eq!(store.used_bytes(), 0);
    Ok(())
}

#[test]
fn secret_reference_remains_symbolic_and_redacted() -> Result<(), String> {
    let input = json!({"$secret":"**redacted**"});
    let mut store = ValueStore::new(4096);
    let cell = store.insert_json(&input)?;
    assert_eq!(store.to_json(&cell), Ok(input));
    Ok(())
}

#[test]
fn invalid_utf8_blob_is_not_serializable_as_text() -> Result<(), String> {
    let mut store = ValueStore::new(4096);
    let blob = store.insert_blob([0xff, 0xfe])?;
    let error = store
        .to_json(&SlotCell::value(SlotValue::Blob(blob), Taint::Clean))
        .expect_err("invalid UTF-8 blob must not serialize as text");
    assert!(error.contains("UTF-8"), "{error}");
    Ok(())
}
