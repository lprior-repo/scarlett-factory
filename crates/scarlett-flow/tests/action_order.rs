use std::collections::VecDeque;

use scarlett_flow::primitives::action_queue::{ActionQueueError, BoundedActionQueue};

fn assert_matches_model<T: PartialEq + std::fmt::Debug>(
    queue: &BoundedActionQueue<T>,
    model: &VecDeque<T>,
) {
    assert_eq!(queue.len(), model.len());
    assert_eq!(queue.is_empty(), model.is_empty());
    assert_eq!(queue.is_full(), model.len() == queue.capacity());
    assert_eq!(queue.remaining_capacity(), queue.capacity() - model.len());
    assert_eq!(queue.front(), model.front());
}

#[test]
fn action_queue_preserves_fifo_order_across_circular_wrap() {
    let mut queue = BoundedActionQueue::new(3).expect("capacity is valid");
    let mut model = VecDeque::with_capacity(3);

    for action in [10, 11, 12] {
        queue.enqueue(action).expect("queue has room");
        model.push_back(action);
    }
    assert_matches_model(&queue, &model);

    assert_eq!(queue.dequeue(), model.pop_front());
    assert_eq!(queue.dequeue(), model.pop_front());

    for action in [13, 14] {
        queue.enqueue(action).expect("dequeued slots are reusable");
        model.push_back(action);
    }
    assert_matches_model(&queue, &model);

    while let Some(expected) = model.pop_front() {
        assert_eq!(queue.dequeue(), Some(expected));
    }
    assert!(queue.dequeue().is_none());
    assert_matches_model(&queue, &model);
}

#[test]
fn full_action_queue_rejects_without_losing_items_and_recovers() {
    let mut queue = BoundedActionQueue::new(2).expect("capacity is valid");
    let mut model = VecDeque::with_capacity(2);

    for action in [20, 21] {
        queue.enqueue(action).expect("queue has room");
        model.push_back(action);
    }

    let error = queue
        .enqueue(22)
        .expect_err("full queue must apply backpressure");
    assert_eq!(
        error,
        ActionQueueError::Full {
            capacity: scarlett_flow::primitives::action_queue::ActionQueueCapacity::new_unchecked(
                2
            ),
        }
    );
    assert_matches_model(&queue, &model);

    assert_eq!(queue.dequeue(), model.pop_front());
    queue.enqueue(22).expect("a dequeue restores capacity");
    model.push_back(22);
    assert_matches_model(&queue, &model);

    assert_eq!(queue.dequeue(), model.pop_front());
    assert_eq!(queue.dequeue(), model.pop_front());
    assert!(queue.dequeue().is_none());
    assert_matches_model(&queue, &model);
}

#[test]
fn action_queue_matches_vecdeque_reference_through_repeated_wraps() {
    let mut queue = BoundedActionQueue::new(4).expect("capacity is valid");
    let mut model = VecDeque::with_capacity(4);

    for action in 0..40 {
        if action % 3 == 0 {
            assert_eq!(queue.dequeue(), model.pop_front());
        }

        let queue_result = queue.enqueue(action);
        let model_result = if model.len() < 4 {
            model.push_back(action);
            Ok(())
        } else {
            Err(())
        };

        match model_result {
            Ok(()) => assert!(queue_result.is_ok()),
            Err(()) => assert!(matches!(queue_result, Err(ActionQueueError::Full { .. }))),
        }
        assert_matches_model(&queue, &model);
    }

    while !model.is_empty() {
        assert_eq!(queue.dequeue(), model.pop_front());
        assert_matches_model(&queue, &model);
    }
    assert!(queue.dequeue().is_none());
}
