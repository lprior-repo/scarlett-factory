use scarlett_flow::frame::Frame;
use scarlett_flow::ids::SlotId;
use scarlett_flow::value::{SlotCell, SlotValue, Taint};

#[test]
fn zero_slot_frame_has_no_readable_slots() -> Result<(), Box<dyn std::error::Error>> {
    let mut frame = Frame::new(0)?;

    assert_eq!(frame.len(), 0);
    assert!(frame.read(SlotId::new(0)).is_none());
    assert!(
        frame
            .write(
                SlotId::new(0),
                SlotCell::value(SlotValue::Null, Taint::Clean)
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn last_valid_slot_can_be_written_and_read_with_taint() -> Result<(), Box<dyn std::error::Error>> {
    let mut frame = Frame::new(3)?;
    let cell = SlotCell::value(SlotValue::I64(41), Taint::Secret);

    frame.write(SlotId::new(2), cell)?;

    assert_eq!(frame.read(SlotId::new(2)), Some(&cell));
    assert_eq!(frame.read(SlotId::new(0)), Some(&SlotCell::empty()));
    assert_eq!(frame.read(SlotId::new(1)), Some(&SlotCell::empty()));
    Ok(())
}

#[test]
fn out_of_bounds_read_and_write_leave_frame_unchanged() -> Result<(), Box<dyn std::error::Error>> {
    let mut frame = Frame::new(2)?;
    let cell = SlotCell::value(SlotValue::Bool(false), Taint::Random);
    frame.write(SlotId::new(0), cell)?;
    let mut before = Frame::new(2)?;
    before.write(
        SlotId::new(0),
        SlotCell::value(SlotValue::Bool(false), Taint::Random),
    )?;

    assert!(frame.read(SlotId::new(2)).is_none());
    assert!(
        frame
            .write(
                SlotId::new(2),
                SlotCell::value(SlotValue::Null, Taint::Secret)
            )
            .is_err()
    );
    assert_eq!(frame, before);
    Ok(())
}

#[test]
fn reset_clears_values_and_stale_taint_before_frame_reuse() -> Result<(), Box<dyn std::error::Error>>
{
    let mut frame = Frame::new(2)?;
    frame.write(
        SlotId::new(0),
        SlotCell::value(SlotValue::I64(7), Taint::Secret),
    )?;
    frame.write(
        SlotId::new(1),
        SlotCell::value(SlotValue::Bool(true), Taint::DerivedFromSecret),
    )?;

    frame.reset();

    assert_eq!(frame.read(SlotId::new(0)), Some(&SlotCell::empty()));
    assert_eq!(frame.read(SlotId::new(1)), Some(&SlotCell::empty()));
    assert!(
        frame
            .read(SlotId::new(0))
            .is_some_and(|cell| cell.taint().is_none() && !cell.is_initialized())
    );
    assert!(
        frame
            .read(SlotId::new(1))
            .is_some_and(|cell| cell.taint().is_none() && !cell.is_initialized())
    );

    let clean = SlotCell::value(SlotValue::I64(9), Taint::Clean);
    frame.write(SlotId::new(0), clean)?;
    assert_eq!(frame.read(SlotId::new(0)), Some(&clean));
    assert_eq!(
        frame.read(SlotId::new(0)).and_then(SlotCell::taint),
        Some(Taint::Clean)
    );
    Ok(())
}

#[test]
fn each_reused_slot_receives_new_taint_instead_of_retaining_old_marker()
-> Result<(), Box<dyn std::error::Error>> {
    let mut frame = Frame::new(1)?;
    let taints = [
        Taint::Clean,
        Taint::DerivedFromSecret,
        Taint::Secret,
        Taint::Random,
        Taint::TimeDependent,
    ];

    for taint in taints {
        frame.write(SlotId::new(0), SlotCell::value(SlotValue::Null, taint))?;
        assert_eq!(
            frame.read(SlotId::new(0)).and_then(SlotCell::taint),
            Some(taint)
        );
        frame.reset();
        assert_eq!(frame.read(SlotId::new(0)).and_then(SlotCell::taint), None);
    }
    Ok(())
}
