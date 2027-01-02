use std::time::Duration;

use scarlett_runtime::stream::replay::ReplayBroker;

#[test]
fn replay_and_live_delivery_are_ordered_and_topic_scoped() -> Result<(), Box<dyn std::error::Error>> {
    let broker = ReplayBroker::new(Duration::from_secs(60));
    broker.publish("first", b"one")?;
    broker.publish("other", b"secret")?;
    let receiver = broker.subscribe("first")?;
    broker.publish("first", b"two")?;
    assert_eq!(&*receiver.try_recv()?, b"one");
    assert_eq!(&*receiver.try_recv()?, b"two");
    assert!(receiver.try_recv().is_err());
    Ok(())
}

#[test]
fn expired_and_old_events_are_not_replayed() -> Result<(), Box<dyn std::error::Error>> {
    let expired = ReplayBroker::new(Duration::ZERO);
    expired.publish("topic", b"old")?;
    assert!(expired.subscribe("topic")?.try_recv().is_err());
    let bounded = ReplayBroker::new(Duration::from_secs(60));
    for number in 0..65_u8 {
        bounded.publish("topic", &[number])?;
    }
    let receiver = bounded.subscribe("topic")?;
    assert_eq!(&*receiver.try_recv()?, &[1]);
    for _ in 0..63 {
        receiver.try_recv()?;
    }
    assert!(receiver.try_recv().is_err());
    Ok(())
}
