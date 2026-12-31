use scarlett_flow::ids::SlotId;
use scarlett_flow::primitives::frame_pool::FramePool;
use scarlett_flow::value::{SlotCell, SlotValue, Taint};

#[test]
fn pool_capacity_boundaries_are_enforced() {
    assert!(FramePool::new(2, 0).is_err());
    assert!(FramePool::new(2, 4_096).is_ok());
    assert!(FramePool::new(2, 4_097).is_err());
}

#[test]
fn empty_pool_rejects_take_until_a_frame_is_returned() -> Result<(), String> {
    let mut pool = FramePool::new(2, 1)?;
    let frame = pool.take()?;

    assert!(pool.is_empty());
    assert_eq!(pool.available(), 0);
    assert!(pool.take().is_err());

    pool.release(frame).map_err(|_| "valid return")?;
    assert!(!pool.is_empty());
    assert_eq!(pool.available(), 1);
    assert_eq!(pool.idle(), 1);
    Ok(())
}

#[test]
fn wrong_shape_returns_are_rejected_without_changing_quota() -> Result<(), String> {
    let mut pool = FramePool::new(2, 1)?;
    let mut other_pool = FramePool::new(3, 1)?;
    let wrong_shape = other_pool.take()?;

    let Err(wrong_shape) = pool.release(wrong_shape) else {
        return Err("wrong pool accepted".into());
    };
    assert_eq!(wrong_shape.len(), 3);
    other_pool.release(wrong_shape).map_err(|_| "lease lost")?;
    assert_eq!(pool.available(), 1);
    assert_eq!(pool.idle(), 0);
    let frame = pool.take()?;
    assert_eq!(frame.len(), 2);
    assert!(pool.is_empty());
    Ok(())
}

#[test]
fn same_shape_from_other_pool_is_rejected_and_returned() -> Result<(), String> {
    let mut pool = FramePool::new(2, 1)?;
    let mut other_pool = FramePool::new(2, 1)?;
    let lease = other_pool.take()?;
    let Err(lease) = pool.release(lease) else {
        return Err("wrong pool accepted".into());
    };
    assert_eq!(lease.len(), 2);
    other_pool.release(lease).map_err(|_| "lease lost")?;
    assert_eq!(pool.available(), 1);
    assert_eq!(pool.idle(), 0);
    Ok(())
}

#[test]
fn reused_secret_frame_is_empty_and_clean() -> Result<(), String> {
    let mut pool = FramePool::new(2, 1)?;
    let mut frame = pool.take()?;
    frame.write(
        SlotId::new(0),
        SlotCell::value(SlotValue::I64(7), Taint::Secret),
    )?;
    frame.write(
        SlotId::new(1),
        SlotCell::value(SlotValue::I64(9), Taint::DerivedFromSecret),
    )?;
    pool.release(frame).map_err(|_| "valid return")?;

    let reused = pool.take()?;
    for slot in [SlotId::new(0), SlotId::new(1)] {
        let cell = reused
            .read(slot)
            .ok_or_else(|| "expected frame slot".to_owned())?;
        assert!(!cell.is_initialized());
        assert_eq!(cell.value_ref(), None);
        assert_eq!(cell.taint(), None);
    }
    Ok(())
}
