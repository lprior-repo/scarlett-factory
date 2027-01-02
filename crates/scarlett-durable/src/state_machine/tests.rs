use super::*;

#[test]
fn empty_snapshot_is_a_decode_error() {
    assert!(matches!(Snapshot::deserialize(&[]), Err(Error::Deserialize(_))));
}

fn machine(id: u64) -> StateMachine {
    StateMachine::new(StateMachineId::new(1, id))
}

fn set(key: &str, value: &[u8]) -> Entry {
    Entry {
        index: EntryIndex(0),
        command: Command::SetState(SetStateCommand {
            key: StateKey(key.to_string()),
            value: Bytes::from_slice(value),
        }),
        completion: None,
    }
}

fn get(key: &str) -> Entry {
    Entry {
        index: EntryIndex(0),
        command: Command::GetState(GetStateCommand {
            key: StateKey(key.to_string()),
        }),
        completion: None,
    }
}

#[test]
fn set_then_get_returns_value() {
    let mut m = machine(1);
    let effects = m.apply(set("k", b"v")).unwrap();
    assert_eq!(
        effects,
        vec![Effect::WriteState(
            StateKey("k".into()),
            Bytes::from_slice(b"v")
        )]
    );
    let effects = m.apply(get("k")).unwrap();
    assert_eq!(
        effects,
        vec![Effect::ReadState(
            StateKey("k".into()),
            Some(Bytes::from_slice(b"v"))
        )]
    );
}

#[test]
fn clear_state_removes_key() {
    let mut m = machine(1);
    m.apply(set("k", b"v")).unwrap();
    let effects = m
        .apply(Entry {
            index: EntryIndex(0),
            command: Command::ClearState(ClearStateCommand {
                key: StateKey("k".into()),
            }),
            completion: None,
        })
        .unwrap();
    assert_eq!(effects, vec![Effect::DeleteState(StateKey("k".into()))]);
    assert!(!m.state.state_table.contains_key(&StateKey("k".into())));
}

#[test]
fn clear_all_state_empties_table() {
    let mut m = machine(1);
    m.apply(set("a", b"1")).unwrap();
    m.apply(set("b", b"2")).unwrap();
    let effects = m
        .apply(Entry {
            index: EntryIndex(0),
            command: Command::ClearAllState,
            completion: None,
        })
        .unwrap();
    assert_eq!(effects, vec![Effect::ClearAllState]);
    assert!(m.state.state_table.is_empty());
}

#[test]
fn apply_advances_next_index_and_logical_clock() {
    let mut m = machine(1);
    m.apply(set("a", b"1")).unwrap();
    m.apply(set("b", b"2")).unwrap();
    assert_eq!(m.state.next_index, EntryIndex(2));
    assert_eq!(m.state.logical_clock, LogicalTime(2));
    assert_eq!(m.state.journal.len(), 2);
    assert!(m.state.journal.contains_key(&EntryIndex(0)));
    assert!(m.state.journal.contains_key(&EntryIndex(1)));
}

#[test]
fn replay_is_deterministic() {
    let entries = vec![
        set("k", b"v"),
        get("k"),
        Entry {
            index: EntryIndex(0),
            command: Command::Sleep(SleepCommand {
                wake_at: LogicalTime(10),
            }),
            completion: None,
        },
    ];
    assert!(Replay::verify_deterministic(StateMachineId::new(1, 1), &entries).unwrap());
}

#[test]
fn snapshot_restore_continues_deterministically() {
    let mut m = machine(1);
    m.apply(set("a", b"1")).unwrap();
    let snap = m.snapshot().unwrap();
    let mut restored = StateMachine::restore(&snap).unwrap();
    restored.apply(set("b", b"2")).unwrap();

    let (full, _) = Replay::replay(
        StateMachineId::new(1, 1),
        &[set("a", b"1"), set("b", b"2")],
    )
    .unwrap();
    assert_eq!(restored.state, full.state);
}

#[test]
fn snapshot_serialize_roundtrip() {
    let mut m = machine(1);
    m.apply(set("k", b"v")).unwrap();
    let snap = m.snapshot().unwrap();
    let bytes = snap.serialize().unwrap();
    let restored = Snapshot::deserialize(&bytes).unwrap();
    assert_eq!(restored, snap);
    restored.verify().unwrap();
}

#[test]
fn snapshot_checksum_detects_tampering() {
    let mut m = machine(1);
    m.apply(set("k", b"v")).unwrap();
    let mut snap = m.snapshot().unwrap();
    snap.state.state_table.insert(
        StateKey("evil".into()),
        Bytes::from_slice(b"x"),
    );
    assert!(snap.verify().is_err());
}

#[test]
fn replay_from_snapshot_equals_replay_from_genesis() {
    let entries = vec![set("a", b"1"), set("b", b"2"), get("a")];
    let (from_genesis, effects_genesis) =
        Replay::replay(StateMachineId::new(1, 1), &entries).unwrap();

    let mut prefix = StateMachine::new(StateMachineId::new(1, 1));
    prefix.apply(entries[0].clone()).unwrap();
    let snap = prefix.snapshot().unwrap();
    let (from_snapshot, effects_snapshot) =
        Replay::replay_from_snapshot(&snap, &entries[1..]).unwrap();

    assert_eq!(from_genesis.state, from_snapshot.state);
    assert_eq!(effects_snapshot, effects_genesis[1..]);
}

#[test]
fn state_machine_id_orders_deterministically() {
    let mut ids: Vec<StateMachineId> = (1..=5).map(|i| StateMachineId::new(1, i)).collect();
    ids.sort();
    assert_eq!(ids, (1..=5).map(|i| StateMachineId::new(1, i)).collect::<Vec<_>>());
}
