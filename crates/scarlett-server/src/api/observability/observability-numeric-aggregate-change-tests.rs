use super::change_percent;
use serde_json::{Value, json};

#[test]
fn avoids_intermediate_overflow_for_representable_changes() {
    assert_eq!(
        change_percent(Some(f64::MAX), Some(-f64::MAX)),
        json!(200.0)
    );
    assert_eq!(
        change_percent(Some(-f64::MAX), Some(f64::MAX)),
        json!(-200.0)
    );
}

#[test]
fn keeps_undefined_and_unrepresentable_changes_null() {
    assert_eq!(change_percent(None, Some(1.0)), Value::Null);
    assert_eq!(change_percent(Some(1.0), None), Value::Null);
    assert_eq!(change_percent(Some(1.0), Some(0.0)), Value::Null);
    assert_eq!(change_percent(Some(f64::INFINITY), Some(1.0)), Value::Null);
    assert_eq!(change_percent(Some(1.0), Some(f64::NAN)), Value::Null);
    assert_eq!(change_percent(Some(f64::MAX), Some(1.0)), Value::Null);
}

#[test]
fn preserves_ordinary_and_near_equal_changes() {
    assert_eq!(change_percent(Some(110.0), Some(100.0)), json!(10.0));
    assert_eq!(change_percent(Some(-90.0), Some(-100.0)), json!(10.0));
    assert_eq!(change_percent(Some(0.0), Some(100.0)), json!(-100.0));
    assert_eq!(change_percent(Some(1.0), Some(1.0)), json!(0.0));
    let near = f64::from_bits(f64::MAX.to_bits() - 1);
    assert_eq!(
        change_percent(Some(f64::MAX), Some(near)),
        json!((f64::MAX - near) / near.abs() * 100.0)
    );
}
