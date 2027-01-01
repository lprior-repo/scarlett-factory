use std::collections::VecDeque;

pub const MAX_ACTION_QUEUE_CAPACITY: usize = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueCapacity(usize);

impl QueueCapacity {
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }

    #[must_use]
    pub const fn new_unchecked(capacity: usize) -> Self {
        Self(capacity)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidQueueCapacity {
    Zero,
    AboveMaximum { maximum: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueError {
    Full {
        capacity: QueueCapacity,
    },
    InvalidCapacity {
        requested: usize,
        reason: InvalidQueueCapacity,
    },
}

impl std::fmt::Display for QueueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Full { capacity } => {
                assert!(capacity.get() > 0);
                assert!(capacity.get() <= MAX_ACTION_QUEUE_CAPACITY);
                write!(f, "action queue full (capacity {})", capacity.get())
            }
            Self::InvalidCapacity { requested, reason } => match reason {
                InvalidQueueCapacity::Zero => {
                    assert_eq!(*requested, 0);
                    write!(f, "invalid action queue capacity {requested}: zero")
                }
                InvalidQueueCapacity::AboveMaximum { maximum } => {
                    assert!(*maximum > 0);
                    assert!(requested > maximum);
                    write!(
                        f,
                        "invalid action queue capacity {requested}: above maximum {maximum}"
                    )
                }
            },
        }
    }
}

impl std::error::Error for QueueError {}

#[derive(Debug, Clone)]
pub struct BoundedQueue<T> {
    items: VecDeque<T>,
    capacity: QueueCapacity,
}

impl<T> BoundedQueue<T> {
    pub fn new(capacity: usize) -> Result<Self, QueueError> {
        let capacity = parse_capacity(capacity)?;
        let items = VecDeque::with_capacity(capacity.get());
        assert!(items.capacity() >= capacity.get());
        Ok(Self { items, capacity })
    }

    pub fn enqueue(&mut self, item: T) -> Result<(), QueueError> {
        assert!(self.capacity.get() > 0);
        assert!(self.items.len() <= self.capacity.get());
        if self.items.len() >= self.capacity.get() {
            return Err(QueueError::Full {
                capacity: self.capacity,
            });
        }
        let before_len = self.items.len();
        self.items.push_back(item);
        assert!(self.items.len() > before_len);
        assert_eq!(self.items.len(), before_len.saturating_add(1));
        assert!(self.items.len() <= self.capacity.get());
        Ok(())
    }

    pub fn dequeue(&mut self) -> Option<T> {
        assert!(self.capacity.get() > 0);
        let before = self.items.len();
        let popped = self.items.pop_front();
        match &popped {
            Some(_) => assert_eq!(self.items.len() + 1, before),
            None => {
                assert_eq!(before, 0);
                assert!(self.items.is_empty());
            }
        }
        popped
    }

    #[must_use]
    pub fn front(&self) -> Option<&T> {
        assert!(self.capacity.get() > 0);
        assert!(self.items.len() <= self.capacity.get());
        self.items.front()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        assert!(self.capacity.get() > 0);
        assert!(self.items.len() <= self.capacity.get());
        self.items.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        assert!(self.capacity.get() > 0);
        self.items.is_empty()
    }

    #[must_use]
    pub fn is_full(&self) -> bool {
        assert!(self.capacity.get() > 0);
        self.items.len() >= self.capacity.get()
    }

    #[must_use]
    pub fn capacity(&self) -> usize {
        assert!(self.capacity.get() > 0);
        assert!(self.capacity.get() <= MAX_ACTION_QUEUE_CAPACITY);
        self.capacity.get()
    }

    #[must_use]
    pub fn remaining_capacity(&self) -> usize {
        assert!(self.capacity.get() > 0);
        let remaining = self.capacity.get().saturating_sub(self.items.len());
        assert!(self.items.len() <= self.capacity.get());
        assert_eq!(self.items.len() + remaining, self.capacity.get());
        remaining
    }

    pub fn clear(&mut self) {
        assert!(self.capacity.get() > 0);
        self.items.clear();
        assert!(self.items.is_empty());
        assert_eq!(self.items.len(), 0);
    }
}

pub type BoundedActionQueue<T> = BoundedQueue<T>;
pub type ActionQueueCapacity = QueueCapacity;
pub type ActionQueueError = QueueError;
pub type InvalidActionQueueCapacity = InvalidQueueCapacity;

fn parse_capacity(capacity: usize) -> Result<QueueCapacity, QueueError> {
    if capacity == 0 {
        assert_eq!(capacity, 0);
        return Err(QueueError::InvalidCapacity {
            requested: capacity,
            reason: InvalidQueueCapacity::Zero,
        });
    }
    assert!(capacity > 0);
    if capacity > MAX_ACTION_QUEUE_CAPACITY {
        assert!(capacity > MAX_ACTION_QUEUE_CAPACITY);
        return Err(QueueError::InvalidCapacity {
            requested: capacity,
            reason: InvalidQueueCapacity::AboveMaximum {
                maximum: MAX_ACTION_QUEUE_CAPACITY,
            },
        });
    }
    assert!(capacity > 0);
    assert!(capacity <= MAX_ACTION_QUEUE_CAPACITY);
    Ok(QueueCapacity(capacity))
}

#[cfg(test)]
mod tests {
    use super::{BoundedQueue, InvalidQueueCapacity, MAX_ACTION_QUEUE_CAPACITY, QueueError};

    #[test]
    fn capacity_is_checked() {
        assert!(matches!(
            BoundedQueue::<u8>::new(0),
            Err(QueueError::InvalidCapacity {
                reason: InvalidQueueCapacity::Zero,
                ..
            })
        ));
        assert!(matches!(
            BoundedQueue::<u8>::new(MAX_ACTION_QUEUE_CAPACITY + 1),
            Err(QueueError::InvalidCapacity {
                reason: InvalidQueueCapacity::AboveMaximum { .. },
                ..
            })
        ));
    }

    #[test]
    fn fifo_reuses_capacity_after_drain_and_rollover() {
        let Ok(mut queue) = BoundedQueue::new(3) else {
            panic!("capacity 3 must be valid");
        };
        assert_eq!(queue.remaining_capacity(), 3);
        for value in 0..3 {
            assert_eq!(queue.enqueue(value), Ok(()));
        }
        assert_eq!(
            queue.enqueue(3),
            Err(QueueError::Full {
                capacity: super::QueueCapacity::new_unchecked(3)
            })
        );
        assert_eq!(queue.dequeue(), Some(0));
        assert_eq!(queue.dequeue(), Some(1));
        assert_eq!(queue.enqueue(3), Ok(()));
        assert_eq!(queue.enqueue(4), Ok(()));
        assert_eq!(queue.dequeue(), Some(2));
        assert_eq!(queue.dequeue(), Some(3));
        assert_eq!(queue.dequeue(), Some(4));
        assert!(queue.is_empty());
        assert_eq!(queue.remaining_capacity(), 3);
    }

    #[test]
    fn clear_releases_all_slots_for_reuse() {
        let Ok(mut queue) = BoundedQueue::new(2) else {
            panic!("capacity 2 must be valid");
        };
        assert_eq!(queue.enqueue(1), Ok(()));
        assert_eq!(queue.enqueue(2), Ok(()));
        queue.clear();
        assert_eq!(queue.len(), 0);
        assert_eq!(queue.enqueue(3), Ok(()));
        assert_eq!(queue.dequeue(), Some(3));
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::{BoundedQueue, QueueCapacity, QueueError};

    #[kani::proof]
    fn bounded_queue_fill_reject_pop_enqueue_preserves_fifo() {
        let first: u8 = kani::any();
        let second: u8 = kani::any();
        let third: u8 = kani::any();
        let fourth: u8 = kani::any();
        let mut queue = BoundedQueue {
            items: std::collections::VecDeque::with_capacity(2),
            capacity: QueueCapacity::new_unchecked(2),
        };
        assert_eq!(queue.enqueue(first), Ok(()));
        assert_eq!(queue.enqueue(second), Ok(()));
        assert_eq!(
            queue.enqueue(third),
            Err(QueueError::Full {
                capacity: QueueCapacity::new_unchecked(2),
            })
        );
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.front(), Some(&first));
        assert_eq!(queue.dequeue(), Some(first));
        assert_eq!(queue.enqueue(third), Ok(()));
        assert_eq!(
            queue.enqueue(fourth),
            Err(QueueError::Full {
                capacity: QueueCapacity::new_unchecked(2),
            })
        );
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.dequeue(), Some(second));
        assert_eq!(queue.dequeue(), Some(third));
        assert!(queue.is_empty());
        assert_eq!(queue.len() + queue.remaining_capacity(), queue.capacity());
    }
}
