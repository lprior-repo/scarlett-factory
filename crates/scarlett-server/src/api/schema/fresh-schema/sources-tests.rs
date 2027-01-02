use super::{StartupSchemaError, statements, validate};

#[test]
fn incomplete_schema_composition_is_rejected() {
    let mut schema = statements();
    assert!(validate(&schema).is_ok());
    let removed = schema.pop().expect("schema contains statements");
    assert!(matches!(
        validate(&schema),
        Err(StartupSchemaError::InvalidComposition {
            actual: 304,
            expected: 305
        })
    ));
    schema.push(removed);
    schema.push("SELECT 1;");
    assert!(matches!(
        validate(&schema),
        Err(StartupSchemaError::InvalidComposition {
            actual: 306,
            expected: 305
        })
    ));
}
