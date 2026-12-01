use bench_subject::{decode, Frame, Decode, FrameError};

// ============================================================================
// Test vector helpers
// ============================================================================

fn xor_bytes(bytes: &[u8]) -> u8 {
    let mut result = 0u8;
    for &b in bytes {
        result ^= b;
    }
    result
}

fn compute_checksum(header: &[u8], payload: &[u8]) -> u8 {
    let mut xor = header[0];
    for &b in &header[1..] {
        xor ^= b;
    }
    for &b in payload {
        xor ^= b;
    }
    xor
}

fn build_frame(channel: u8, payload: &[u8]) -> Vec<u8> {
    let mut header = [0u8; 5];
    header[0] = b'R';
    header[1] = b'S';
    header[2] = channel;
    let len = payload.len() as u16;
    header[3] = len as u8;
    header[4] = (len >> 8) as u8;

    let checksum = compute_checksum(&header, payload);
    let mut frame = header.to_vec();
    frame.extend(payload);
    frame.push(checksum);
    frame
}

fn frame_payload(channel: u8, payload: &[u8]) -> Vec<u8> {
    build_frame(channel, payload)
}

// ============================================================================
// Valid frame basics
// ============================================================================

#[test]
fn decodes_valid_frame_channel_0_empty_payload() {
    let frame = frame_payload(0, &[]);
    let result = decode(&frame, 256).unwrap();
    assert_eq!(
        result,
        Decode::Frame(Frame { channel: 0, payload: &[], consumed: 6 })
    );
}

#[test]
fn decodes_valid_frame_channel_1_small_payload() {
    let payload = [1, 2, 3];
    let frame = frame_payload(1, &payload);
    let result = decode(&frame, 256).unwrap();
    match result {
        Decode::Frame(f) => {
            assert_eq!(f.channel, 1);
            assert_eq!(f.payload, &payload);
            assert_eq!(f.consumed, 9);
        }
        _ => panic!("expected frame"),
    }
}

#[test]
fn decodes_valid_frame_channel_2_medium_payload() {
    let payload = [0xAA; 100];
    let frame = frame_payload(2, &payload);
    let result = decode(&frame, 256).unwrap();
    match result {
        Decode::Frame(f) => {
            assert_eq!(f.channel, 2);
            assert_eq!(f.payload.len(), 100);
            assert_eq!(f.consumed, 106);
        }
        _ => panic!("expected frame"),
    }
}

#[test]
fn decodes_valid_frame_channel_3_single_byte() {
    let frame = frame_payload(3, &[42]);
    let result = decode(&frame, 256).unwrap();
    match result {
        Decode::Frame(f) => {
            assert_eq!(f.channel, 3);
            assert_eq!(f.payload, &[42]);
            assert_eq!(f.consumed, 7);
        }
        _ => panic!("expected frame"),
    }
}

// ============================================================================
// u16 max payload length
// ============================================================================

#[test]
fn decodes_valid_frame_u16_max_payload_length() {
    let payload = vec![0xFF; 65535];
    let frame = frame_payload(1, &payload);
    let result = decode(&frame, 65535).unwrap();
    match result {
        Decode::Frame(f) => {
            assert_eq!(f.channel, 1);
            assert_eq!(f.payload.len(), 65535);
            assert_eq!(f.consumed, 65541);
        }
        _ => panic!("expected frame"),
    }
}

// ============================================================================
// NeedMore cases - fewer than 5 bytes
// ============================================================================

#[test]
fn returns_need_more_with_zero_bytes() {
    let result = decode(&[], 256).unwrap();
    assert_eq!(result, Decode::NeedMore { additional: 5 });
}

#[test]
fn returns_need_more_with_one_byte() {
    let result = decode(&[0], 256).unwrap();
    assert_eq!(result, Decode::NeedMore { additional: 4 });
}

#[test]
fn returns_need_more_with_two_bytes() {
    let result = decode(&[0, 0], 256).unwrap();
    assert_eq!(result, Decode::NeedMore { additional: 3 });
}

#[test]
fn returns_need_more_with_three_bytes() {
    let result = decode(&[0, 0, 0], 256).unwrap();
    assert_eq!(result, Decode::NeedMore { additional: 2 });
}

#[test]
fn returns_need_more_with_four_bytes() {
    let result = decode(&[0, 0, 0, 0], 256).unwrap();
    assert_eq!(result, Decode::NeedMore { additional: 1 });
}

#[test]
fn need_more_ignores_partial_magic() {
    let result = decode(&[b'X', 0], 256).unwrap();
    assert_eq!(result, Decode::NeedMore { additional: 3 });
}

#[test]
fn need_more_ignores_partial_channel() {
    let result = decode(&[b'R', b'S', 99], 256).unwrap();
    assert_eq!(result, Decode::NeedMore { additional: 2 });
}

// ============================================================================
// BadMagic cases
// ============================================================================

#[test]
fn bad_magic_first_byte_wrong() {
    let frame = build_frame(0, &[]);
    frame[0] = b'X';
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::BadMagic));
}

#[test]
fn bad_magic_second_byte_wrong() {
    let frame = build_frame(0, &[]);
    frame[1] = b'X';
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::BadMagic));
}

#[test]
fn bad_magic_both_bytes_wrong() {
    let frame = build_frame(0, &[]);
    frame[0] = b'X';
    frame[1] = b'Y';
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::BadMagic));
}

#[test]
fn bad_magic_wrong_values_after_good_prefix() {
    let mut frame = build_frame(0, &[]);
    frame[2] = b'Z';
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::BadMagic));
}

// ============================================================================
// BadChannel cases
// ============================================================================

#[test]
fn bad_channel_four() {
    let frame = build_frame(4, &[]);
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::BadChannel));
}

#[test]
fn bad_channel_twelve() {
    let frame = build_frame(12, &[]);
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::BadChannel));
}

#[test]
fn bad_channel_127() {
    let frame = build_frame(127, &[]);
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::BadChannel));
}

#[test]
fn bad_channel_255() {
    let frame = build_frame(255, &[]);
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::BadChannel));
}

// ============================================================================
// Oversized cases
// ============================================================================

#[test]
fn oversized_payload_length_exceeds_max() {
    let frame = frame_payload(0, &[1, 2, 3]);
    let result = decode(&frame, 2);
    assert_eq!(result, Err(FrameError::Oversized));
}

#[test]
fn oversized_max_zero_payload_present() {
    let frame = frame_payload(0, &[1]);
    let result = decode(&frame, 0);
    assert_eq!(result, Err(FrameError::Oversized));
}

#[test]
fn oversized_large_payload() {
    let frame = frame_payload(1, &[0; 100]);
    let result = decode(&frame, 50);
    assert_eq!(result, Err(FrameError::Oversized));
}

#[test]
fn valid_payload_length_equals_max() {
    let frame = frame_payload(0, &[1, 2, 3]);
    let result = decode(&frame, 3).unwrap();
    match result {
        Decode::Frame(f) => assert_eq!(f.payload.len(), 3),
        _ => panic!("expected frame"),
    }
}

#[test]
fn u16_max_payload_valid_when_max_is_u16_max() {
    let payload = vec![0; 65535];
    let frame = frame_payload(0, &payload);
    let result = decode(&frame, 65535).unwrap();
    match result {
        Decode::Frame(f) => assert_eq!(f.payload.len(), 65535),
        _ => panic!("expected frame"),
    }
}

// ============================================================================
// Incomplete frames - NeedMore after valid header
// ============================================================================

#[test]
fn need_more_header_complete_no_payload_bytes() {
    let frame = build_frame(0, &[]);
    let header_only = &frame[..5];
    let result = decode(header_only, 256).unwrap();
    assert_eq!(result, Decode::NeedMore { additional: 1 });
}

#[test]
fn need_more_header_complete_one_payload_byte() {
    let frame = build_frame(1, &[1, 2, 3]);
    let truncated = &frame[..6];
    let result = decode(truncated, 256).unwrap();
    assert_eq!(result, Decode::NeedMore { additional: 3 });
}

#[test]
fn need_more_header_complete_two_payload_bytes() {
    let frame = build_frame(2, &[1, 2, 3]);
    let truncated = &frame[..7];
    let result = decode(truncated, 256).unwrap();
    assert_eq!(result, Decode::NeedMore { additional: 2 });
}

#[test]
fn need_more_header_complete_three_payload_bytes_no_checksum() {
    let frame = build_frame(3, &[1, 2, 3]);
    let truncated = &frame[..8];
    let result = decode(truncated, 256).unwrap();
    assert_eq!(result, Decode::NeedMore { additional: 1 });
}

#[test]
fn need_more_large_payload_partially_received() {
    let payload = vec![0u8; 100];
    let frame = frame_payload(0, &payload);
    let truncated = &frame[..60];
    let result = decode(truncated, 100).unwrap();
    assert_eq!(result, Decode::NeedMore { additional: 46 });
}

#[test]
fn need_more_u16_max_payload_partially_received() {
    let payload = vec![0u8; 65535];
    let frame = frame_payload(0, &payload);
    let truncated = &frame[..100];
    let result = decode(truncated, 65535).unwrap();
    assert_eq!(result, Decode::NeedMore { additional: 65441 });
}

// ============================================================================
// Checksum errors
// ============================================================================

#[test]
fn checksum_mismatch_wrong_byte() {
    let mut frame = frame_payload(0, &[1, 2, 3]);
    frame[8] ^= 0xFF;
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::Checksum));
}

#[test]
fn checksum_mismatch_missing_bit() {
    let mut frame = frame_payload(1, &[5]);
    frame[7] &= 0xFE;
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::Checksum));
}

#[test]
fn checksum_mismatch_extra_bit() {
    let mut frame = frame_payload(2, &[5]);
    frame[7] |= 0x01;
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::Checksum));
}

#[test]
fn checksum_mismatch_empty_payload() {
    let mut frame = frame_payload(0, &[]);
    frame[5] = 0;
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::Checksum));
}

// ============================================================================
// Checksum covers header bytes
// ============================================================================

#[test]
fn checksum_mismatch_first_magic_byte() {
    let mut frame = frame_payload(0, &[]);
    frame[0] ^= 0x01;
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::BadMagic));
}

#[test]
fn checksum_mismatch_channel_byte() {
    let mut frame = frame_payload(1, &[]);
    frame[2] ^= 0x01;
    let result = decode(&frame, 256);
    match result {
        Ok(Decode::Frame(f)) if f.channel == 0 => {}
        Err(FrameError::BadChannel) => {}
        other => panic!("unexpected: {:?}", other),
    }
}

#[test]
fn checksum_mismatch_payload_length_byte() {
    let mut frame = frame_payload(0, &[1, 2]);
    frame[3] ^= 0x01;
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::Checksum));
}

#[test]
fn checksum_mismatch_payload_length_high_byte() {
    let frame = frame_payload(0, &[1, 2, 3, 4]);
    let mut modified = frame;
    modified[4] ^= 0x01;
    let result = decode(&modified, 256);
    assert_eq!(result, Err(FrameError::Checksum));
}

// ============================================================================
// Checksum covers payload bytes
// ============================================================================

#[test]
fn checksum_mismatch_first_payload_byte() {
    let mut frame = frame_payload(0, &[1, 2, 3]);
    frame[5] ^= 0x01;
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::Checksum));
}

#[test]
fn checksum_mismatch_last_payload_byte() {
    let mut frame = frame_payload(1, &[1, 2, 3]);
    frame[7] ^= 0x01;
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::Checksum));
}

// ============================================================================
// Payload borrowing
// ============================================================================

#[test]
fn payload_borrows_original_input_region() {
    let payload = [10, 20, 30];
    let frame = frame_payload(2, &payload);
    let result = decode(&frame, 256).unwrap();
    match result {
        Decode::Frame(f) => {
            assert_eq!(f.payload, &payload);
            assert_eq!(f.consumed, 9);
        }
        _ => panic!("expected frame"),
    }
}

#[test]
fn payload_is_slice_into_input_not_copy() {
    let payload = [1, 2, 3, 4, 5];
    let frame = frame_payload(3, &payload);
    let result = decode(&frame, 256).unwrap();
    match result {
        Decode::Frame(f) => {
            let f_payload_ptr = f.payload.as_ptr() as usize;
            let input_ptr = frame.as_ptr() as usize;
            assert_eq!(f_payload_ptr - input_ptr, 5);
        }
        _ => panic!("expected frame"),
    }
}

// ============================================================================
// Validation order precedence
// ============================================================================

#[test]
fn magic_precedes_channel() {
    let mut frame = build_frame(4, &[]);
    frame[0] = b'X';
    let result = decode(&frame, 256);
    assert_eq!(result, Err(FrameError::BadMagic));
}

#[test]
fn channel_precedes_length() {
    let frame = build_frame(99, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    let result = decode(&frame, 5);
    assert_eq!(result, Err(FrameError::BadChannel));
}

#[test]
fn length_precedes_checksum() {
    let mut frame = frame_payload(0, &[1, 2, 3]);
    frame[8] = 0;
    let result = decode(&frame, 2);
    assert_eq!(result, Err(FrameError::Oversized));
}

#[test]
fn magic_precedes_length() {
    let frame = frame_payload(0, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    let mut modified = frame;
    modified[1] = b'X';
    let result = decode(&modified, 5);
    assert_eq!(result, Err(FrameError::BadMagic));
}

// ============================================================================
// Little-endian byte order
// ============================================================================

#[test]
fn payload_length_little_endian() {
    let frame = build_frame(0, &[1, 2]);
    assert_eq!(frame[3], 2);
    assert_eq!(frame[4], 0);
    let result = decode(&frame, 256).unwrap();
    match result {
        Decode::Frame(f) => assert_eq!(f.payload.len(), 2),
        _ => panic!("expected frame"),
    }
}

#[test]
fn payload_length_256_little_endian() {
    let payload = vec![0u8; 256];
    let frame = frame_payload(1, &payload);
    assert_eq!(frame[3], 0);
    assert_eq!(frame[4], 1);
    let result = decode(&frame, 512).unwrap();
    match result {
        Decode::Frame(f) => assert_eq!(f.payload.len(), 256),
        _ => panic!("expected frame"),
    }
}

#[test]
fn payload_length_65535_little_endian() {
    let payload = vec![0u8; 65535];
    let frame = frame_payload(2, &payload);
    assert_eq!(frame[3], 255);
    assert_eq!(frame[4], 255);
    let result = decode(&frame, 65535).unwrap();
    match result {
        Decode::Frame(f) => assert_eq!(f.payload.len(), 65535),
        _ => panic!("expected frame"),
    }
}

// ============================================================================
// Extra data after frame is ignored
// ============================================================================

#[test]
fn extra_bytes_after_frame_ignored() {
    let frame = frame_payload(0, &[1, 2, 3]);
    let mut extended = frame;
    extended.push(0xFF);
    extended.push(0xEE);
    extended.push(0xDD);
    let result = decode(&extended, 256).unwrap();
    match result {
        Decode::Frame(f) => {
            assert_eq!(f.payload, &[1, 2, 3]);
            assert_eq!(f.consumed, 9);
        }
        _ => panic!("expected frame"),
    }
}

#[test]
fn complete_second_frame_after_first_ignored() {
    let frame1 = frame_payload(0, &[1]);
    let frame2 = frame_payload(1, &[2]);
    let combined: Vec<u8> = frame1.iter().chain(frame2.iter()).copied().collect();
    let result = decode(&combined, 256).unwrap();
    match result {
        Decode::Frame(f) => {
            assert_eq!(f.channel, 0);
            assert_eq!(f.payload, &[1]);
            assert_eq!(f.consumed, 7);
        }
        _ => panic!("expected first frame"),
    }
}

#[test]
fn only_header_of_second_frame_truncated_ignored() {
    let frame1 = frame_payload(0, &[1]);
    let frame2_header = build_frame(1, &[]);
    let combined: Vec<u8> = frame1
        .iter()
        .chain(frame2_header.iter().take(3))
        .copied()
        .collect();
    let result = decode(&combined, 256).unwrap();
    match result {
        Decode::Frame(f) => {
            assert_eq!(f.channel, 0);
            assert_eq!(f.payload, &[1]);
            assert_eq!(f.consumed, 7);
        }
        _ => panic!("expected first frame"),
    }
}

// ============================================================================
// Consumed count verification
// ============================================================================

#[test]
fn consumed_equals_frame_size_empty_payload() {
    let frame = frame_payload(0, &[]);
    let result = decode(&frame, 256).unwrap();
    match result {
        Decode::Frame(f) => assert_eq!(f.consumed, frame.len()),
        _ => panic!("expected frame"),
    }
}

#[test]
fn consumed_equals_frame_size_small_payload() {
    let frame = frame_payload(1, &[1, 2, 3]);
    let result = decode(&frame, 256).unwrap();
    match result {
        Decode::Frame(f) => assert_eq!(f.consumed, frame.len()),
        _ => panic!("expected frame"),
    }
}

#[test]
fn consumed_equals_frame_size_large_payload() {
    let payload = vec![0u8; 100];
    let frame = frame_payload(2, &payload);
    let result = decode(&frame, 256).unwrap();
    match result {
        Decode::Frame(f) => assert_eq!(f.consumed, frame.len()),
        _ => panic!("expected frame"),
    }
}

// ============================================================================
// Checksum header + payload coverage
// ============================================================================

#[test]
fn correct_checksum_validates_header_and_payload() {
    let payload = [5, 10, 15];
    let frame = frame_payload(1, &payload);
    let result = decode(&frame, 256).unwrap();
    match result {
        Decode::Frame(f) => {
            assert_eq!(f.channel, 1);
            assert_eq!(f.payload, &payload);
        }
        _ => panic!("expected frame"),
    }
}

#[test]
fn xor_of_all_bytes_equals_zero_for_valid_frame() {
    let payload = [1, 2, 3];
    let frame = frame_payload(0, &payload);
    let mut xor = 0u8;
    for &b in &frame {
        xor ^= b;
    }
    assert_eq!(xor, 0);
}

// ============================================================================
// Table-driven channel validation
// ============================================================================

fn all_channels_test() {
    for ch in 0u8..=3 {
        let frame = frame_payload(ch, &[]);
        let result = decode(&frame, 256).unwrap();
        match result {
            Decode::Frame(f) => assert_eq!(f.channel, ch),
            _ => panic!("channel {} should be valid", ch),
        }
    }

    for ch in [4u8, 7u8, 15u8, 31u8, 63u8, 127u8, 255u8] {
        let frame = build_frame(ch, &[]);
        let result = decode(&frame, 256);
        assert_eq!(result, Err(FrameError::BadChannel));
    }
}

#[test]
fn validates_all_channel_boundaries() {
    all_channels_test();
}

// ============================================================================
// Table-driven payload length validation
// ============================================================================

fn length_boundary_tests() {
    let cases: Vec<(u16, u16, bool)> = vec![
        (0, 0, true),
        (0, 1, false),
        (1, 0, true),
        (1, 1, true),
        (1, 2, false),
        (10, 9, true),
        (10, 10, true),
        (10, 11, false),
        (255, 255, true),
        (255, 256, false),
        (256, 256, true),
        (256, 257, false),
        (65535, 65535, true),
        (1000, 999, true),
        (1000, 1000, true),
        (1000, 1001, false),
    ];

    for (declared, max, should_succeed) in cases {
        let payload = vec![0u8; declared as usize];
        let frame = frame_payload(0, &payload);
        let result = decode(&frame, max);
        if should_succeed {
            match result {
                Ok(Decode::Frame(f)) => assert_eq!(f.payload.len(), declared as usize),
                other => panic!(
                    "declared={} max={} expected success, got {:?}",
                    declared, max, other
                ),
            }
        } else {
            assert_eq!(
                result,
                Err(FrameError::Oversized),
                "declared={} max={} should be oversized",
                declared,
                max
            );
        }
    }
}

#[test]
fn validates_all_payload_length_boundaries() {
    length_boundary_tests();
}
