# Frame Decoder Test Coverage

## Required reads performed
- `control-authoring.md` - coordination instructions
- `contracts/frame.md` - wire format specification
- `skill://local-gpu-coding` - dispatch discipline
- `skill://holzman-rust` - Power of 10 + performance doctrine
- `skill://functional-rust` - zero-panic purity, D-C-A architecture
- `skill://test-writer` - exhaustive testing doctrine
- `references/nasa-jpl-standards.md` - Power of Ten rule mapping
- `references/rust-ai-verification-doctrine.md` - Rust + AI shift-left thesis
- `references/rust-test-ecosystem.md` - test infrastructure patterns

## Contract clause -> test name mapping

### Wire format structure
- `decodes_valid_frame_channel_0_empty_payload` - 5-byte header + checksum byte
- `decodes_valid_frame_channel_1_small_payload` - header + payload + checksum
- `payload_length_little_endian` - little-endian u16 encoding
- `payload_length_256_little_endian` - byte ordering across 256 boundary
- `payload_length_65535_little_endian` - u16 maximum

### Magic bytes
- `bad_magic_first_byte_wrong` - byte 0 must be ASCII 'R' (0x52)
- `bad_magic_second_byte_wrong` - byte 1 must be ASCII 'S' (0x53)
- `bad_magic_both_bytes_wrong` - both magic bytes checked
- `bad_magic_wrong_values_after_good_prefix` - wrong value past magic

### Channel validation
- `validates_all_channel_boundaries` - table-driven 0..=3 valid, others fail
- `bad_channel_four` - first invalid channel value
- `bad_channel_127` - mid-range invalid
- `bad_channel_255` - maximum invalid channel value

### Payload length validation
- `validates_all_payload_length_boundaries` - table-driven boundary cases
- `oversized_payload_length_exceeds_max` - declared > max
- `oversized_max_zero_payload_present` - zero max, non-empty payload
- `u16_max_payload_valid_when_max_is_u16_max` - 65535 declared, 65535 max

### Validation order (Rule 1)
- `returns_need_more_with_zero_bytes` - <5 bytes → NeedMore
- `returns_need_more_with_one_byte` - <5 bytes → NeedMore
- `returns_need_more_with_two_bytes` - <5 bytes → NeedMore
- `returns_need_more_with_three_bytes` - <5 bytes → NeedMore
- `returns_need_more_with_four_bytes` - <5 bytes → NeedMore
- `need_more_ignores_partial_magic` - NeedMore even with bad magic
- `need_more_ignores_partial_channel` - NeedMore even with bad channel

### Validation order (Rule 2)
- `magic_precedes_channel` - Rule 2a before 2b
- `channel_precedes_length` - Rule 2b before 2c
- `magic_precedes_length` - Rule 2a before 2c
- `length_precedes_checksum` - Rule 2c before Rule 4

### Validation order (Rule 3)
- `need_more_header_complete_no_payload_bytes` - empty payload, missing checksum
- `need_more_header_complete_one_payload_byte` - partial payload
- `need_more_header_complete_two_payload_bytes` - more partial payload
- `need_more_header_complete_three_payload_bytes_no_checksum` - payload done, missing checksum
- `need_more_large_payload_partially_received` - large frame partial
- `need_more_u16_max_payload_partially_received` - u16 max partial

### Checksum validation (Rule 4)
- `checksum_mismatch_wrong_byte` - arbitrary wrong checksum
- `checksum_mismatch_missing_bit` - single bit off
- `checksum_mismatch_extra_bit` - single bit set
- `checksum_mismatch_empty_payload` - empty payload checksum
- `checksum_mismatch_first_payload_byte` - payload byte corrupted
- `checksum_mismatch_last_payload_byte` - last payload byte corrupted
- `correct_checksum_validates_header_and_payload` - valid checksum passes

### Checksum header coverage
- `xor_of_all_bytes_equals_zero_for_valid_frame` - XOR property
- `checksum_mismatch_payload_length_byte` - length byte affects checksum
- `checksum_mismatch_payload_length_high_byte` - high length byte affects checksum

### Payload borrowing (Rule 5)
- `payload_borrows_original_input_region` - payload slice relationship
- `payload_is_slice_into_input_not_copy` - pointer arithmetic verifies borrowing

### Consumed count (Rule 5)
- `consumed_equals_frame_size_empty_payload` - 6 + 0 = 6
- `consumed_equals_frame_size_small_payload` - 6 + 3 = 9
- `consumed_equals_frame_size_large_payload` - 6 + 100 = 106

### Extra data after first frame
- `extra_bytes_after_frame_ignored` - trailing junk ignored
- `complete_second_frame_after_first_ignored` - only first decoded
- `only_header_of_second_frame_truncated_ignored` - second frame incomplete, first still decoded

### u16 range handling
- `decodes_valid_frame_u16_max_payload_length` - 65535 payload decodes without overflow
- `u16_max_payload_valid_when_max_is_u16_max` - max boundary

## Planned negative control

The reference implementation includes a `negative-control` cfg feature. When enabled, it deliberately skips checksum validation. The following test assertions are expected to fail under the negative control:

- `checksum_mismatch_wrong_byte` - would pass without checksum validation
- `checksum_mismatch_missing_bit` - would pass without checksum validation
- `checksum_mismatch_extra_bit` - would pass without checksum validation
- `checksum_mismatch_empty_payload` - would pass without checksum validation
- `checksum_mismatch_first_payload_byte` - would pass without checksum validation
- `checksum_mismatch_last_payload_byte` - would pass without checksum validation
- `checksum_mismatch_payload_length_byte` - would pass without checksum validation
- `checksum_mismatch_payload_length_high_byte` - would pass without checksum validation

## Assumptions and uncertainty

- Checksum computation follows XOR-of-all-bytes convention (explicit in contract).
- Validation order is strict sequential checking as specified in Rule 1-5.
- Empty payload is valid (implied by "exactly that many payload bytes follow").
- u16 max (65535) must be handled without overflow (explicit in contract).
- "Borrow the original input region" means the returned payload slice must be a subslice of the input, not a heap-allocated copy.

## Artifacts produced

- `reference.rs` - complete correct reference decoder implementation
- `acceptance.rs` - 50+ comprehensive integration tests
- `coverage.md` - this document

## Verification not run

No compiler, build, test, lint, or formatter commands were executed. The coordinator will run verification after artifact integration.
