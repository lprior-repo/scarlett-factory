use super::*;
use std::collections::BTreeSet;
use std::str::FromStr;

#[test]
fn partition_id_bounds_and_next() {
    assert_eq!(PartitionId::MIN.as_u16(), 0);
    assert_eq!(PartitionId::MAX.as_u16(), u16::MAX);
    assert_eq!(
        PartitionId::new_unchecked(41).next(),
        PartitionId::new_unchecked(42)
    );
    // next() saturates at MAX instead of wrapping to 0.
    assert_eq!(PartitionId::MAX.next(), PartitionId::MAX);
    assert_eq!(
        PartitionId::new_unchecked(u16::MAX - 1).next(),
        PartitionId::MAX
    );
}

#[test]
fn partition_id_conversions_and_display() {
    let id = PartitionId::new_unchecked(7);
    assert_eq!(u16::from(id), 7);
    assert_eq!(u32::from(id), 7);
    assert_eq!(u64::from(id), 7);
    assert_eq!(PartitionId::from(9u16), PartitionId::new_unchecked(9));
    assert_eq!(format!("{id}"), "7");
    assert_eq!(format!("{id:?}"), "7");
    assert_eq!(
        PartitionId::from_str("123").unwrap(),
        PartitionId::new_unchecked(123)
    );
    assert!(PartitionId::from_str("65536").is_err());
    assert!(PartitionId::from_str("-1").is_err());
    assert!(PartitionId::from_str("").is_err());
}

#[test]
fn partition_id_orders_numerically() {
    let mut ids: Vec<PartitionId> = [3u16, 1, 2, 1].into_iter().map(PartitionId::from).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![
            PartitionId::new_unchecked(1),
            PartitionId::new_unchecked(1),
            PartitionId::new_unchecked(2),
            PartitionId::new_unchecked(3)
        ]
    );
    assert!(PartitionId::new_unchecked(1) < PartitionId::new_unchecked(2));
    // Hash + Eq agree: duplicates collapse in a set.
    let set: BTreeSet<PartitionId> = ids.into_iter().collect();
    assert_eq!(set.len(), 3);
}

#[test]
fn leader_epoch_sentinels_and_next() {
    assert_eq!(LeaderEpoch::INVALID.as_u64(), 0);
    assert_eq!(LeaderEpoch::INITIAL.as_u64(), 1);
    assert!(!LeaderEpoch::INVALID.is_valid());
    assert!(LeaderEpoch::INITIAL.is_valid());
    assert_eq!(LeaderEpoch::INITIAL.next(), LeaderEpoch::new_unchecked(2));
    assert_eq!(LeaderEpoch::INVALID.next(), LeaderEpoch::INITIAL);
    assert_eq!(
        LeaderEpoch::new_unchecked(u64::MAX).next(),
        LeaderEpoch::new_unchecked(u64::MAX)
    );
}

#[test]
fn leader_epoch_display_and_parse() {
    assert_eq!(format!("{}", LeaderEpoch::new_unchecked(42)), "e42");
    assert_eq!(format!("{:?}", LeaderEpoch::new_unchecked(42)), "e42");
    assert_eq!(
        LeaderEpoch::from_str("42").unwrap(),
        LeaderEpoch::new_unchecked(42)
    );
    assert!(LeaderEpoch::from_str("e42").is_err());
    assert!(LeaderEpoch::from_str("-1").is_err());
    assert_eq!(u64::from(LeaderEpoch::new_unchecked(5)), 5);
    assert_eq!(LeaderEpoch::from(5u64), LeaderEpoch::new_unchecked(5));
    assert!(LeaderEpoch::INITIAL < LeaderEpoch::new_unchecked(2));
}

#[test]
fn state_machine_id_orders_by_key_then_invocation() {
    let mut ids = vec![
        StateMachineId::new(2, 1),
        StateMachineId::new(1, 9),
        StateMachineId::new(1, 2),
        StateMachineId::new(2, 0),
    ];
    ids.sort();
    assert_eq!(
        ids,
        vec![
            StateMachineId::new(1, 2),
            StateMachineId::new(1, 9),
            StateMachineId::new(2, 0),
            StateMachineId::new(2, 1),
        ]
    );
    assert_eq!(StateMachineId::default(), StateMachineId::new(0, 0));
}

#[test]
fn state_machine_id_display_and_equality() {
    let id = StateMachineId::new(7, 42);
    assert_eq!(format!("{id}"), "7:42");
    assert_eq!(id, StateMachineId::new(7, 42));
    assert_ne!(id, StateMachineId::new(7, 43));
    assert_ne!(id, StateMachineId::new(8, 42));
    // Copy: using the id twice does not move it.
    let _ = id;
    let _ = id;
}

#[test]
fn state_key_and_bytes_helpers() {
    let key = StateKey::new("counter");
    assert_eq!(key.as_str(), "counter");
    assert_eq!(format!("{key}"), "counter");
    assert_eq!(StateKey::from("a"), StateKey::new("a"));
    assert_eq!(StateKey::from(String::from("b")), StateKey::new("b"));
    assert!(StateKey::new("a") < StateKey::new("b"));

    let bytes = Bytes::from_slice(b"hello");
    assert_eq!(bytes.as_slice(), b"hello");
    assert_eq!(bytes.len(), 5);
    assert!(!bytes.is_empty());
    assert_eq!(Bytes::from(b"hi".as_slice()).as_slice(), b"hi");
    assert_eq!(Bytes::from(vec![1u8, 2, 3]).as_slice(), &[1, 2, 3]);
    assert!(Bytes::default().is_empty());
}

#[test]
fn logical_time_next_saturates() {
    assert_eq!(LogicalTime::new(3).next(), LogicalTime(4));
    assert_eq!(LogicalTime::new(u64::MAX).next(), LogicalTime(u64::MAX));
    assert_eq!(format!("{}", LogicalTime::new(9)), "9");
    assert_eq!(u64::from(LogicalTime(11)), 11);
    assert_eq!(LogicalTime::from(2u64), LogicalTime::new(2));
}

#[test]
fn effect_variants_are_distinct_and_cloneable() {
    let target = StateMachineId::new(1, 2);
    let key = StateKey::new("k");
    let value = Bytes::from_slice(b"v");
    let effects = vec![
        Effect::WriteState {
            key: key.clone(),
            value: value.clone(),
        },
        Effect::DeleteState { key: key.clone() },
        Effect::ClearAllState,
        Effect::ReadState {
            key: key.clone(),
            value: Some(value.clone()),
        },
        Effect::ReadState {
            key: key.clone(),
            value: None,
        },
        Effect::ScheduleTimer {
            fire_at: LogicalTime::new(10),
            payload: value.clone(),
        },
        Effect::Call {
            target,
            payload: value.clone(),
        },
        Effect::Notify {
            target,
            payload: value.clone(),
        },
        Effect::Invoke {
            target,
            payload: value.clone(),
        },
        Effect::CompleteAwakeable {
            awakeable_id: 1,
            payload: value.clone(),
        },
        Effect::CompletePromise {
            promise_id: 2,
            payload: value.clone(),
        },
        Effect::SendSignal {
            target,
            signal: "ping".to_string(),
            payload: value.clone(),
        },
        Effect::EmitOutput {
            payload: value.clone(),
        },
        Effect::AttachInvocation { invocation_id: 3 },
        Effect::GetInvocationOutput {
            invocation_id: 3,
            value: None,
        },
    ];
    for (i, effect) in effects.iter().enumerate() {
        assert_eq!(&effects[i], effect);
        assert_eq!(&effects[i].clone(), effect);
        assert!(!format!("{effect:?}").is_empty());
    }
    assert_ne!(
        Effect::ReadState {
            key: key.clone(),
            value: Some(value.clone())
        },
        Effect::ReadState {
            key: key.clone(),
            value: None
        }
    );
    assert_ne!(Effect::ClearAllState, Effect::DeleteState { key });
}

#[test]
fn state_machine_state_starts_empty() {
    let state = StateMachineState::new(StateMachineId::new(1, 1));
    assert_eq!(state.id, StateMachineId::new(1, 1));
    assert!(state.is_empty());
    assert_eq!(state.len(), 0);
    assert_eq!(state.next_entry_index, 0);
    assert_eq!(state.logical_clock, LogicalTime(0));
    assert_eq!(state.get(&StateKey::new("missing")), None);
    assert_eq!(StateMachineState::default().id, StateMachineId::default());
}

#[test]
fn state_machine_state_set_get_remove_clear() {
    let mut state = StateMachineState::new(StateMachineId::new(1, 1));
    state.set(StateKey::new("a"), Bytes::from_slice(b"1"));
    state.set(StateKey::new("b"), Bytes::from_slice(b"2"));
    assert_eq!(state.len(), 2);
    assert_eq!(
        state.get(&StateKey::new("a")).map(Bytes::as_slice),
        Some(b"1".as_slice())
    );

    // Overwriting replaces the value without growing the table.
    state.set(StateKey::new("a"), Bytes::from_slice(b"1'"));
    assert_eq!(state.len(), 2);
    assert_eq!(
        state.get(&StateKey::new("a")).map(Bytes::as_slice),
        Some(b"1'".as_slice())
    );

    assert_eq!(
        state.remove(&StateKey::new("a")),
        Some(Bytes::from_slice(b"1'"))
    );
    assert_eq!(state.remove(&StateKey::new("a")), None);
    assert_eq!(state.len(), 1);

    state.clear();
    assert!(state.is_empty());
    assert_eq!(state.len(), 0);
}

#[test]
fn state_machine_state_table_iterates_in_key_order() {
    let mut state = StateMachineState::new(StateMachineId::new(1, 1));
    for key in ["z", "a", "m"] {
        state.set(StateKey::new(key), Bytes::from_slice(b"v"));
    }
    let keys: Vec<&str> = state.state_table.keys().map(StateKey::as_str).collect();
    assert_eq!(keys, vec!["a", "m", "z"]);
}

#[test]
fn partition_state_starts_empty_without_leader() {
    let state = PartitionState::new(PartitionId::new_unchecked(3));
    assert_eq!(state.id, PartitionId::new_unchecked(3));
    assert_eq!(state.leader_epoch, LeaderEpoch::INVALID);
    assert_eq!(state.next_lsn, 0);
    assert!(state.is_empty());
    assert_eq!(state.state_machine_count(), 0);
    assert_eq!(state.get_state_machine(&StateMachineId::new(1, 1)), None);
}

#[test]
fn partition_state_hosts_state_machines() {
    let mut partition = PartitionState::new(PartitionId::new_unchecked(1));
    partition.leader_epoch = LeaderEpoch::INITIAL;
    partition.next_lsn = 1;

    let id = StateMachineId::new(1, 1);
    let mut machine = StateMachineState::new(id);
    machine.set(StateKey::new("k"), Bytes::from_slice(b"v"));
    partition.insert_state_machine(machine);

    assert_eq!(partition.state_machine_count(), 1);
    assert!(!partition.is_empty());
    let hosted = partition.get_state_machine(&id).expect("hosted");
    assert_eq!(
        hosted.get(&StateKey::new("k")).map(Bytes::as_slice),
        Some(b"v".as_slice())
    );

    // Mutable access sees the same state.
    partition
        .get_state_machine_mut(&id)
        .expect("hosted")
        .set(StateKey::new("k2"), Bytes::from_slice(b"w"));
    assert_eq!(partition.get_state_machine(&id).unwrap().len(), 2);

    // Re-inserting under the same id replaces, not duplicates.
    partition.insert_state_machine(StateMachineState::new(id));
    assert_eq!(partition.state_machine_count(), 1);
    assert!(partition.get_state_machine(&id).unwrap().is_empty());

    let removed = partition.remove_state_machine(&id).expect("removed");
    assert_eq!(removed.id, id);
    assert!(partition.is_empty());
    assert_eq!(partition.remove_state_machine(&id), None);
}

#[test]
fn partition_state_orders_by_state_machine_id() {
    let mut partition = PartitionState::new(PartitionId::new_unchecked(0));
    for id in [
        StateMachineId::new(2, 1),
        StateMachineId::new(1, 9),
        StateMachineId::new(1, 2),
    ] {
        partition.insert_state_machine(StateMachineState::new(id));
    }
    let ids: Vec<StateMachineId> = partition.state_machines.keys().copied().collect();
    assert_eq!(
        ids,
        vec![
            StateMachineId::new(1, 2),
            StateMachineId::new(1, 9),
            StateMachineId::new(2, 1),
        ]
    );
}
