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
            Self::Full { capacity } => write!(f, "action queue full (capacity {})", capacity.get()),
            Self::InvalidCapacity { requested, reason } => match reason {
                InvalidQueueCapacity::Zero => {
                    write!(f, "invalid action queue capacity {requested}: zero")
                }
                InvalidQueueCapacity::AboveMaximum { maximum } => {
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
        Ok(Self {
            items: VecDeque::with_capacity(capacity.get()),
            capacity,
        })
    }

    pub fn enqueue(&mut self, item: T) -> Result<(), QueueError> {
        if self.items.len() >= self.capacity.get() {
            return Err(QueueError::Full {
                capacity: self.capacity,
            });
        }
        self.items.push_back(item);
        Ok(())
    }

    pub fn dequeue(&mut self) -> Option<T> {
        self.items.pop_front()
    }

    #[must_use]
    pub fn front(&self) -> Option<&T> {
        self.items.front()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[must_use]
    pub fn is_full(&self) -> bool {
        self.items.len() >= self.capacity.get()
    }

    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity.get()
    }

    #[must_use]
    pub fn remaining_capacity(&self) -> usize {
        self.capacity.get().saturating_sub(self.items.len())
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

pub type BoundedActionQueue<T> = BoundedQueue<T>;
pub type ActionQueueCapacity = QueueCapacity;
pub type ActionQueueError = QueueError;
pub type InvalidActionQueueCapacity = InvalidQueueCapacity;

fn parse_capacity(capacity: usize) -> Result<QueueCapacity, QueueError> {
    if capacity == 0 {
        return Err(QueueError::InvalidCapacity {
            requested: capacity,
            reason: InvalidQueueCapacity::Zero,
        });
    }
    if capacity > MAX_ACTION_QUEUE_CAPACITY {
        return Err(QueueError::InvalidCapacity {
            requested: capacity,
            reason: InvalidQueueCapacity::AboveMaximum {
                maximum: MAX_ACTION_QUEUE_CAPACITY,
            },
        });
    }
    Ok(QueueCapacity(capacity))
}

#[cfg(test)]
mod tests {
    use super::{BoundedQueue, InvalidQueueCapacity, QueueError, MAX_ACTION_QUEUE_CAPACITY};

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
        let mut queue = match BoundedQueue::new(3) {
            Ok(queue) => queue,
            Err(_) => return,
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
        let mut queue = match BoundedQueue::new(2) {
            Ok(queue) => queue,
            Err(_) => return,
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
