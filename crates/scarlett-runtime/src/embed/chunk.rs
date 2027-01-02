pub(crate) const fn is_js_space(unit: u16) -> bool {
    matches!(
        unit,
        0x09..=0x0D
            | 0x20
            | 0xA0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
            | 0xFEFF
    )
}

fn split_js_whitespace(units: &[u16]) -> Vec<&[u16]> {
    let mut words = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < units.len() {
        if is_js_space(units[i]) {
            words.push(&units[start..i]);
            while i < units.len() && is_js_space(units[i]) {
                i += 1;
            }
            start = i;
        } else {
            i += 1;
        }
    }
    words.push(&units[start..]);
    words
}

pub(super) fn bounded_chunks(
    units: &[u16],
    max_chars: usize,
    limit: usize,
) -> Option<Vec<Vec<u16>>> {
    if max_chars == 0 {
        return Some(Vec::new());
    }
    let mut chunks: Vec<Vec<u16>> = Vec::new();
    let mut current: Vec<u16> = Vec::new();

    for word in split_js_whitespace(units) {
        if word.len() > max_chars {
            if !current.is_empty() {
                if chunks.len() == limit {
                    return None;
                }
                chunks.push(std::mem::take(&mut current));
            }
            let mut start = 0;
            while start < word.len() {
                let mut end = start + (word.len() - start).min(max_chars);
                if end < word.len()
                    && (0xD800..=0xDBFF).contains(&word[end - 1])
                    && (0xDC00..=0xDFFF).contains(&word[end])
                {
                    if end == start + 1 {
                        end += 1;
                    } else {
                        end -= 1;
                    }
                }
                if chunks.len() == limit {
                    return None;
                }
                chunks.push(word[start..end].to_vec());
                start = end;
            }
            continue;
        }
        let separator = usize::from(!current.is_empty());
        if current.len() + separator + word.len() > max_chars {
            if !current.is_empty() {
                if chunks.len() == limit {
                    return None;
                }
                chunks.push(std::mem::take(&mut current));
            }
            current = word.to_vec();
        } else {
            if !current.is_empty() {
                current.push(u16::from(b' '));
            }
            current.extend_from_slice(word);
        }
    }
    if !current.is_empty() {
        if chunks.len() == limit {
            return None;
        }
        chunks.push(current);
    }
    Some(chunks)
}
