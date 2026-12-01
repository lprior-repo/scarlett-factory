#[derive(Debug, PartialEq, Eq)]
pub enum FrameError {
    BadMagic,
    BadChannel,
    Oversized,
    Checksum,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    pub channel: u8,
    pub payload: &'a [u8],
    pub consumed: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decode<'a> {
    NeedMore { additional: usize },
    Frame(Frame<'a>),
}

pub fn decode(input: &[u8], max_payload: u16) -> Result<Decode<'_>, FrameError> {
    if input.len() < 5 {
        return Ok(Decode::NeedMore {
            additional: 5 - input.len(),
        });
    }

    if input[0] != b'R' || input[1] != b'S' {
        return Err(FrameError::BadMagic);
    }

    let channel = input[2];
    if channel > 3 {
        return Err(FrameError::BadChannel);
    }

    let declared_len = u16::from_le_bytes([input[3], input[4]]);
    if declared_len > max_payload {
        return Err(FrameError::Oversized);
    }

    let declared_len_usize = declared_len as usize;
    let total_needed = 6 + declared_len_usize;
    if input.len() < total_needed {
        return Ok(Decode::NeedMore {
            additional: total_needed - input.len(),
        });
    }

    let payload = &input[5..5 + declared_len_usize];
    let mut xor = input[0];
    for &b in &input[1..5] {
        xor ^= b;
    }
    for &b in payload {
        xor ^= b;
    }
    if xor != input[5 + declared_len_usize] {
        // Negative control mutation: skip checksum validation entirely.
        // Under cfg(feature = "negative-control"), this returns Ok instead
        // of Checksum error, allowing frames with wrong checksums to pass.
        if !cfg!(feature = "negative-control") {
            return Err(FrameError::Checksum);
        }
    }

    Ok(Decode::Frame(Frame {
        channel,
        payload,
        consumed: total_needed,
    }))
}
