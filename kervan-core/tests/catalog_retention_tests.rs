use kervan_core::engine::catalog::events::types::{Precondition, UncommittedEvent};
use kervan_core::engine::catalog::events::CatalogEventLog;

fn log_with_n_events(n: usize) -> CatalogEventLog {
    let log = CatalogEventLog::new_in_memory().expect("in-memory log");
    for i in 0..n {
        let event = UncommittedEvent::entry_invalidated(format!("reason-{i}"), None, None, None)
            .expect("event");
        log.append(
            &format!("entry/test:urn-{i}"),
            Precondition::Unconditional,
            vec![event],
        )
        .expect("append");
    }
    log
}

#[test]
fn prune_respects_consumer_checkpoint_watermark() {
    let log = log_with_n_events(5);
    log.set_checkpoint("watch", 2).unwrap();

    let deleted = log.prune_events_before_seq(5).unwrap();
    assert_eq!(deleted, 1, "only events below the watermark are deleted");
    assert_eq!(log.read_all(None, None).unwrap().len(), 4);

    log.set_checkpoint("watch", 5).unwrap();
    let deleted = log.prune_events_before_seq(5).unwrap();
    assert_eq!(deleted, 3, "newly-released events are pruned");
    assert_eq!(log.last_seq().unwrap(), 5, "seq numbering is preserved");
    assert_eq!(log.read_all(None, None).unwrap().len(), 1);
}

#[test]
fn prune_without_consumers_follows_the_bound() {
    let log = log_with_n_events(5);
    let deleted = log.prune_events_before_seq(3).unwrap();
    assert_eq!(deleted, 2, "events below the bound are pruned");
    let remaining = log.read_all(None, None).unwrap();
    assert_eq!(remaining.len(), 3);
    assert!(remaining.iter().all(|r| r.seq >= 3));
}

#[test]
fn zero_retention_disables_pruning() {
    let log = log_with_n_events(3);
    let deleted = log.prune_events_older_than(0).unwrap();
    assert_eq!(deleted, 0);
    assert_eq!(log.read_all(None, None).unwrap().len(), 3);
}

#[test]
fn age_window_keeps_recent_events() {
    let log = log_with_n_events(3);
    let deleted = log.prune_events_older_than(90).unwrap();
    assert_eq!(deleted, 0);
    assert_eq!(log.read_all(None, None).unwrap().len(), 3);
}
