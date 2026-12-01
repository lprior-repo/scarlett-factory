# Frame decoder contract v1
Implement one Rust 2024 library, `bench_subject`, using core/std only. No dependencies, allocations, unsafe, panics, I/O or global state. All public types below derive Debug, PartialEq, Eq. Public fields and variants are exact; private helpers are unrestricted.

```rust
pub enum FrameError { BadMagic, BadChannel, Oversized, Checksum }
pub struct Frame<'a> { pub channel: u8, pub payload: &'a [u8], pub consumed: usize }
pub enum Decode<'a> { NeedMore { additional: usize }, Frame(Frame<'a>) }
pub fn decode(input: &[u8], max_payload: u16) -> Result<Decode<'_>, FrameError>;
```

Wire format: bytes 0 and 1 are ASCII `R` and `S`; byte 2 is channel 0..=3; bytes 3 and 4 encode payload length as little-endian u16. These five bytes are the header. Exactly that many payload bytes follow, then one checksum byte. The checksum equals the XOR of ALL five header bytes and ALL payload bytes. Additional input after this first complete frame is ignored. Empty payloads are valid. Returned payload must borrow the original input region, not a copy; consumed is header + payload + checksum (6 + payload length).

Exact validation order:
1. If fewer than five bytes are present, return NeedMore with exactly 5 - input.len(), even if the partial magic/channel is bad.
2. With a complete header, check magic first, channel second, then declared payload length against max_payload. Return the corresponding error immediately, even if the payload/checksum is incomplete.
3. If that valid header's full frame is incomplete, return NeedMore with exactly (6 + declared length) - input.len().
4. Validate the checksum of the FIRST frame only. A mismatch is Checksum.
5. Return the frame and consumed count. Do not require the entire supplied input to be one frame.

Handle the entire u16 length range, including 65535, without overflow or panic. No additional API requirements. Implement the declared API, not a changed or generalized protocol.
