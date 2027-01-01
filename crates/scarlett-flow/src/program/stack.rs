use super::*;

pub(super) struct SmallStack<T> {
    inline: ArrayVec<T, INLINE_STACK_CAP>,
    spill: Option<Vec<T>>,
}

impl<T> SmallStack<T> {
    pub(super) fn new() -> Self {
        Self {
            inline: ArrayVec::new(),
            spill: None,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.spill.as_ref().map_or(self.inline.len(), Vec::len)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn as_slice(&self) -> &[T] {
        self.spill.as_deref().unwrap_or(&self.inline)
    }

    pub(super) fn last(&self) -> Option<&T> {
        self.as_slice().last()
    }

    pub(super) fn push(&mut self, value: T) {
        let prior = self.len();
        if let Some(spill) = self.spill.as_mut() {
            spill.push(value);
        } else if self.inline.len() < INLINE_STACK_CAP {
            self.inline.push(value);
        } else {
            let mut spill = Vec::with_capacity(INLINE_STACK_CAP * 2);
            spill.extend(self.inline.drain(..));
            spill.push(value);
            self.spill = Some(spill);
        }
        assert_eq!(self.len(), prior + 1, "push must grow the stack by one");
    }

    pub(super) fn pop(&mut self) -> Option<T> {
        let prior = self.len();
        let value = if let Some(spill) = self.spill.as_mut() {
            spill.pop()
        } else {
            self.inline.pop()
        };
        self.refill_inline();
        assert!(
            self.len() + 1 == prior || value.is_none(),
            "pop must shrink the stack by one"
        );
        value
    }

    pub(super) fn split_off(&mut self, at: usize) -> Self {
        assert!(at <= self.len(), "split point must be within the stack");
        if let Some(spill) = self.spill.take() {
            if at == 0 {
                self.inline = ArrayVec::new();
                return Self::from_vec(spill);
            }
            if at == spill.len() {
                self.spill = Some(spill);
                self.refill_inline();
                return Self::new();
            }
            let mut tail = spill;
            let prefix = tail.split_off(at);
            assert!(!prefix.is_empty(), "interior splits must produce a prefix");
            self.spill = if tail.len() > INLINE_STACK_CAP {
                Some(tail)
            } else {
                self.inline = tail.into_iter().collect();
                None
            };
            return Self::from_vec(prefix);
        }
        let tail = self.inline.drain(at..).collect();
        Self {
            inline: tail,
            spill: None,
        }
    }

    pub(super) fn refill_inline(&mut self) {
        let Some(mut spill) = self.spill.take() else {
            return;
        };
        if spill.len() <= INLINE_STACK_CAP {
            self.inline = spill.drain(..).collect();
            assert!(self.spill.is_none(), "drained spill must not be restored");
        } else {
            self.spill = Some(spill);
        }
    }

    pub(super) fn from_vec(mut values: Vec<T>) -> Self {
        if values.len() <= INLINE_STACK_CAP {
            Self {
                inline: values.drain(..).collect(),
                spill: None,
            }
        } else {
            Self {
                inline: ArrayVec::new(),
                spill: Some(values),
            }
        }
    }

    pub(super) fn into_vec(self) -> Vec<T> {
        match self.spill {
            Some(spill) => spill,
            None => self.inline.into_iter().collect(),
        }
    }
}

impl<T> Default for SmallStack<T> {
    fn default() -> Self {
        Self::new()
    }
}

pub(super) struct CountingWriter {
    pub(super) count: usize,
    pub(super) limit: usize,
}

impl Write for CountingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let added = bytes.len();
        self.count = self.count.saturating_add(added);
        assert!(self.count >= added, "byte count must not overflow");
        if self.count > self.limit {
            return Err(io::Error::other("expression output exceeds byte limit"));
        }
        Ok(added)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn push_checked(
    stack: &mut SmallStack<Value>,
    sizes: &mut SmallStack<usize>,
    value: Value,
    live_bytes: &mut usize,
) -> Result<(), String> {
    let size = json_size(&value)?;
    let next = live_bytes.saturating_add(size);
    assert!(
        next >= *live_bytes,
        "live byte accounting must not overflow"
    );
    if next > MAX_LIVE_BYTES {
        return Err("expression live value limit exceeded".into());
    }
    *live_bytes = next;
    stack.push(value);
    sizes.push(size);
    assert_eq!(
        stack.len(),
        sizes.len(),
        "size tracking must mirror the stack"
    );
    Ok(())
}

pub(super) fn pop_checked(
    stack: &mut SmallStack<Value>,
    sizes: &mut SmallStack<usize>,
    live_bytes: &mut usize,
) -> Result<Value, String> {
    let value = stack
        .pop()
        .ok_or_else(|| "expression stack underflow".to_string())?;
    let size = sizes
        .pop()
        .ok_or_else(|| "expression stack underflow".to_string())?;
    assert!(
        size <= *live_bytes,
        "popped size must be accounted in live bytes"
    );
    *live_bytes = live_bytes.saturating_sub(size);
    assert_eq!(
        stack.len(),
        sizes.len(),
        "size tracking must mirror the stack"
    );
    Ok(value)
}

