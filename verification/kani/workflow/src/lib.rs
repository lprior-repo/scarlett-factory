#[path = "../../../../crates/scarlett-runtime/src/workflow/native/cursor.rs"]
mod cursor;

use cursor::Cursor;

#[kani::proof]
fn cursor_constructor_accepts_only_bounded_lengths() {
    let length = kani::any::<usize>();
    let cursor = Cursor::new(length);
    if (1..=512).contains(&length) {
        assert!(cursor.is_some());
        kani::cover!(length == 1);
        kani::cover!(length == 512);
    } else {
        assert!(cursor.is_none());
        kani::cover!(length == 0);
        kani::cover!(length == 513);
        kani::cover!(length == usize::MAX);
    }
}

#[kani::proof]
fn cursor_rejects_stale_future_duplicate_and_out_of_range_acknowledgements() {
    let length = kani::any::<usize>();
    kani::assume((2..=3).contains(&length));
    let mut cursor = Cursor::new(length).unwrap();
    let stale = kani::any::<usize>();
    kani::assume(stale != 0);
    let future = length;
    let out_of_range = usize::MAX;
    assert_eq!(cursor.next(), Some(0));
    assert!(!cursor.acknowledge(stale));
    assert_eq!(cursor.next(), Some(0));
    assert!(!cursor.acknowledge(future));
    assert_eq!(cursor.next(), Some(0));
    assert!(!cursor.acknowledge(out_of_range));
    assert_eq!(cursor.next(), Some(0));
    assert!(cursor.acknowledge(0));
    assert!(!cursor.acknowledge(0));
    assert_eq!(cursor.next(), Some(1));
    kani::cover!(length == 2 && stale != 0 && cursor.next() == Some(1));
    kani::cover!(length == 3 && stale != 0 && cursor.next() == Some(1));
}

#[kani::proof]
fn cursor_two_step_progression_exhausts_exactly() {
    let mut cursor = Cursor::new(2).unwrap();
    assert_eq!(cursor.next(), Some(0));
    assert!(cursor.acknowledge(0));
    assert_eq!(cursor.next(), Some(1));
    assert!(cursor.acknowledge(1));
    assert_eq!(cursor.next(), None);
    assert!(!cursor.acknowledge(0));
    assert!(!cursor.acknowledge(1));
    assert_eq!(cursor.next(), None);
    kani::cover!(cursor.next().is_none());
}

#[kani::proof]
fn cursor_three_step_progression_exhausts_exactly() {
    let mut cursor = Cursor::new(3).unwrap();
    assert_eq!(cursor.next(), Some(0));
    assert!(cursor.acknowledge(0));
    assert_eq!(cursor.next(), Some(1));
    assert!(cursor.acknowledge(1));
    assert_eq!(cursor.next(), Some(2));
    assert!(cursor.acknowledge(2));
    assert_eq!(cursor.next(), None);
    assert!(!cursor.acknowledge(2));
    assert_eq!(cursor.next(), None);
    kani::cover!(cursor.next().is_none());
}
