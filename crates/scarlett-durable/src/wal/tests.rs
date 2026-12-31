use super::*;
use std::fs::OpenOptions;
use std::io::Write;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("scarlett-durable-wal-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn append_assigns_sequential_lsns_and_replays() {
    let dir = temp_dir("append");
    let wal = Wal::open(&dir).unwrap();
    assert_eq!(wal.next_lsn(), 1);
    let mut writer = wal.writer().unwrap();
    let r1 = writer.append(b"first").unwrap();
    let r2 = writer.append(b"second").unwrap();
    let r3 = writer.append(b"third").unwrap();
    assert_eq!((r1.lsn, r2.lsn, r3.lsn), (1, 2, 3));

    let mut reader = wal.reader().unwrap();
    let records = reader.replay_all().unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(records[0].data, b"first");
    assert_eq!(records[1].data, b"second");
    assert_eq!(records[2].data, b"third");
    assert_eq!(records[2].lsn, 3);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reopen_resumes_at_next_lsn() {
    let dir = temp_dir("reopen");
    {
        let wal = Wal::open(&dir).unwrap();
        let mut writer = wal.writer().unwrap();
        writer.append(b"a").unwrap();
        writer.append(b"b").unwrap();
    }
    let wal = Wal::open(&dir).unwrap();
    assert_eq!(wal.next_lsn(), 3);
    let mut writer = wal.writer().unwrap();
    let r = writer.append(b"c").unwrap();
    assert_eq!(r.lsn, 3);

    let mut reader = wal.reader().unwrap();
    let records = reader.replay_all().unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(records[2].data, b"c");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn append_batch_writes_all_records() {
    let dir = temp_dir("batch");
    let wal = Wal::open(&dir).unwrap();
    let mut writer = wal.writer().unwrap();
    writer.append_batch(&[WalRecord::new(1, b"x".to_vec()), WalRecord::new(2, b"yy".to_vec())]).unwrap();
    let mut reader = wal.reader().unwrap();
    let records = reader.replay_all().unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[1].data, b"yy");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn torn_tail_is_truncated_on_open() {
    let dir = temp_dir("torn-tail");
    {
        let wal = Wal::open(&dir).unwrap();
        let mut writer = wal.writer().unwrap();
        writer.append(b"good-1").unwrap();
        writer.append(b"good-2").unwrap();
    }
    // Simulate a torn write: partial frame bytes at the tail.
    let path = segment_path(&dir, 1);
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(&[0xA1, 0x47, 0x4F, 0x4C, 0x09, 0x00]).unwrap(); // partial header
    file.sync_all().unwrap();
    drop(file);

    let wal = Wal::open(&dir).unwrap();
    assert_eq!(wal.next_lsn(), 3);
    // Truncation happened: file now ends at the last valid frame.
    let mut reader = wal.reader().unwrap();
    let records = reader.replay_all().unwrap();
    assert_eq!(records.len(), 2);

    // Appending after recovery continues at the right LSN.
    let mut writer = wal.writer().unwrap();
    let r = writer.append(b"after-recovery").unwrap();
    assert_eq!(r.lsn, 3);
    let mut reader = wal.reader().unwrap();
    assert_eq!(reader.replay_all().unwrap().len(), 3);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_crc_stops_replay() {
    let dir = temp_dir("corrupt-crc");
    let wal = Wal::open(&dir).unwrap();
    let mut writer = wal.writer().unwrap();
    writer.append(b"ok").unwrap();
    writer.append(b"bad").unwrap();
    drop(writer);

    // Flip a payload byte in the second frame: CRC no longer matches.
    let path = segment_path(&dir, 1);
    let mut bytes = fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    fs::write(&path, &bytes).unwrap();

    let mut reader = wal.reader().unwrap();
    let records = reader.replay_all().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].data, b"ok");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn empty_wal_replays_nothing() {
    let dir = temp_dir("empty");
    let wal = Wal::open(&dir).unwrap();
    let mut reader = wal.reader().unwrap();
    assert!(reader.replay_all().unwrap().is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn crc32_known_vector() {
    // Standard check value for CRC-32/ISO-HDLC.
    assert_eq!(crc32_ieee(b"123456789"), 0xCBF43926);
}
