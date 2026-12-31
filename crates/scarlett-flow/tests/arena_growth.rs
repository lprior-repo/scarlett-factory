use scarlett_flow::ids::{ListId, ObjectId};
use scarlett_flow::value::{SlotCell, SlotValue, Taint};
use scarlett_flow::value_store::{ObjectField, ValueStore};
use serde_json::json;

#[test]
fn nested_secret_taint_blocks_serialization_from_a_clean_root(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut store = ValueStore::new(4096);
    let inner = store.insert_cells(
        vec![SlotCell::value(SlotValue::I64(11), Taint::Secret)].into_boxed_slice(),
    )?;
    let root = store.insert_cells(
        vec![SlotCell::value(SlotValue::List(inner), Taint::Clean)].into_boxed_slice(),
    )?;
    let error = store
        .to_json(&SlotCell::value(SlotValue::List(root), Taint::Clean))
        .expect_err("nested secret taint must remain non-serializable");
    assert!(error.contains("secret"), "{error}");

    let derived = store.insert_cells(
        vec![SlotCell::value(
            SlotValue::I64(13),
            Taint::DerivedFromSecret,
        )]
        .into_boxed_slice(),
    )?;
    let derived_root = store.insert_cells(
        vec![SlotCell::value(SlotValue::List(derived), Taint::Clean)].into_boxed_slice(),
    )?;
    let error = store
        .to_json(&SlotCell::value(
            SlotValue::List(derived_root),
            Taint::Clean,
        ))
        .expect_err("nested derived-secret taint must remain non-serializable");
    assert!(error.contains("secret"), "{error}");
    Ok(())
}

#[test]
fn clean_nested_cells_round_trip_and_empty_cell_rejection_is_atomic(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut store = ValueStore::new(4096);
    let clean_inner = store
        .insert_cells(vec![SlotCell::value(SlotValue::I64(17), Taint::Clean)].into_boxed_slice())?;
    let clean_root = store.insert_cells(
        vec![SlotCell::value(SlotValue::List(clean_inner), Taint::Clean)].into_boxed_slice(),
    )?;
    let root_cell = SlotCell::value(SlotValue::List(clean_root), Taint::Clean);
    assert_eq!(store.to_json(&root_cell), Ok(json!([[17]])));

    let before = store.used_bytes();
    assert!(store
        .insert_cells(
            vec![
                SlotCell::empty(),
                SlotCell::value(SlotValue::I64(19), Taint::Clean)
            ]
            .into_boxed_slice()
        )
        .is_err());
    assert_eq!(store.used_bytes(), before);
    Ok(())
}

#[test]
fn repeated_nested_list_references_hit_the_expansion_bound(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut store = ValueStore::new(1024 * 1024);
    let mut value = SlotValue::I64(1);
    for _ in 0..18 {
        let list = store.insert_list(vec![value, value].into_boxed_slice())?;
        value = SlotValue::List(list);
    }

    let error = store
        .to_json(&scarlett_flow::value::SlotCell::value(
            value,
            scarlett_flow::value::Taint::Clean,
        ))
        .expect_err("expanded output must stop at the serialization budget");
    assert!(error.contains("output limit"), "{error}");
    Ok(())
}

#[test]
fn containers_reject_ids_from_another_store() -> Result<(), Box<dyn std::error::Error>> {
    let mut foreign = ValueStore::new(4096);
    let foreign_list = foreign.insert_list(vec![SlotValue::I64(7)].into_boxed_slice())?;
    let foreign_key = foreign.insert_symbol("field")?;
    let foreign_object = foreign.insert_object(
        vec![ObjectField::clean(foreign_key, SlotValue::I64(8))].into_boxed_slice(),
    )?;

    let mut local = ValueStore::new(4096);
    let before = local.used_bytes();
    assert!(local
        .insert_list(vec![SlotValue::List(foreign_list)].into_boxed_slice())
        .is_err());
    assert_eq!(local.used_bytes(), before);
    assert!(local
        .insert_object(
            vec![ObjectField::clean(
                scarlett_flow::ids::SymbolId::new(0),
                SlotValue::Object(foreign_object),
            )]
            .into_boxed_slice(),
        )
        .is_err());
    assert_eq!(local.used_bytes(), before);
    Ok(())
}

#[test]
fn distinct_symbol_ids_with_the_same_spelling_are_duplicate_object_keys(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut store = ValueStore::new(4096);
    let first = store.insert_symbol("same")?;
    let second = store.insert_symbol("same")?;
    assert_ne!(first, second);
    let before = store.used_bytes();

    assert!(store
        .insert_object(
            vec![
                ObjectField::clean(first, SlotValue::I64(1)),
                ObjectField::clean(second, SlotValue::I64(2)),
            ]
            .into_boxed_slice(),
        )
        .is_err());
    assert_eq!(store.used_bytes(), before);
    assert!(store.object(ObjectId::new(0)).is_err());
    Ok(())
}

#[test]
fn failed_nested_json_charge_rolls_back_every_arena_and_remains_usable(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut store = ValueStore::new(40);
    let before = store.used_bytes();
    assert!(store
        .insert_json(&json!({"key": ["a string longer than the remaining budget"]}))
        .is_err());
    assert_eq!(store.used_bytes(), before);

    let cell = store.insert_json(&json!("ok"))?;
    assert_eq!(store.to_json(&cell), Ok(json!("ok")));
    assert!(store.list(ListId::new(0)).is_err());
    assert!(store.symbol(scarlett_flow::ids::SymbolId::new(0)).is_ok());
    Ok(())
}
