use std::collections::HashSet;

use serde_json::json;

use crate::config::Config;

use super::state::{
    group_id, merge_selection, receiver_active, record, record_failure, selection_order, Monitor,
    ReceiverSelection,
};

#[test]
fn alert_consumption_rejects_stale_group_before_first_poll() {
    let mut config = Config {
        ai_token: Some("current-group-token-at-least-32-bytes".into()),
        ..Default::default()
    };
    let group = group_id(config.ai_token.as_deref().unwrap());
    let mut m = Monitor {
        enabled: true,
        device_id: "local".into(),
        sync_configured: true,
        sync_group: Some(group.clone()),
        selection: Some(ReceiverSelection {
            device_id: "local".into(),
            display_name: "local".into(),
            counter: 1,
            operation_id: "op".into(),
            enabled: true,
            group,
        }),
        ..Default::default()
    };
    assert!(receiver_active(&m, &config));
    config.ai_token = Some("another-group-token-at-least-32-bytes".into());
    assert!(!receiver_active(&m, &config));
    config.ai_token = None;
    assert!(!receiver_active(&m, &config));
    m.sync_configured = false;
    m.sync_group = None;
    m.selection = None;
    assert!(receiver_active(&m, &config));
}

fn declaration(id: &str, counter: u64, enabled: bool, group: &str) -> ReceiverSelection {
    ReceiverSelection {
        device_id: uuid::Uuid::new_v4().to_string(),
        display_name: id.into(),
        counter,
        operation_id: id.into(),
        enabled,
        group: group.into(),
    }
}

#[test]
fn concurrent_declarations_have_stable_lamport_tiebreak_and_restart_roundtrip() {
    let left = declaration("a", 7, true, "g");
    let right = declaration("b", 7, false, "g");
    assert_eq!(selection_order(&left, &right), std::cmp::Ordering::Less);
    let restored: ReceiverSelection =
        serde_json::from_slice(&serde_json::to_vec(&right).unwrap()).unwrap();
    assert_eq!(restored, right);
}

#[test]
fn stale_group_declaration_is_ignored() {
    let mut m = Monitor::default();
    let foreign = declaration("z", 99, true, "old-group");
    merge_selection(&mut m, foreign, "current-group");
    assert!(m.selection.is_none());
    assert!(!m.enabled);
}

#[test]
fn newly_selected_receiver_does_not_replay_the_first_feed() {
    let mut m = Monitor {
        enabled: true,
        baseline_pending: HashSet::from(["peer".to_owned()]),
        ..Default::default()
    };
    record(
        &mut m,
        "peer".into(),
        "peer",
        vec![json!({"id":"old","tool":"codex","session_id":"s","hook":"Stop","sequence":1})],
    );
    assert!(m.alerts.is_empty());
    assert!(m.baseline_sources.contains("peer"));
    assert!(!m.baseline_pending.contains("peer"));
}

#[test]
fn unchanged_feed_does_not_need_persistence() {
    let mut m = Monitor::default();
    let event = json!({"id":"a","tool":"codex","session_id":"s","hook":"Stop","sequence":1});
    record(
        &mut m,
        "local".into(),
        "pc",
        vec![event.clone(), event.clone()],
    );
    assert!(m.dirty);
    assert_eq!(m.seen.len(), 1);
    m.dirty = false;
    record(&mut m, "local".into(), "pc", vec![event]);
    assert!(!m.dirty);
    assert_eq!(m.seen.len(), 1);
}

#[test]
fn fetch_failure_marks_local_offline_and_recovery_clears_error() {
    let mut m = Monitor::default();
    record(&mut m, "local".into(), "pc", vec![]);
    assert_eq!(m.devices["local"]["online"], true);
    // Establishing the source baseline must be persisted even for an
    // empty first feed; subsequent health changes alone need no write.
    assert!(m.dirty);
    m.dirty = false;
    record_failure(&mut m, "local".into(), "pc");
    assert_eq!(m.devices["local"]["online"], false);
    assert!(m.devices["local"]["error"].is_string());
    assert!(!m.dirty);
    record(&mut m, "local".into(), "pc", vec![]);
    assert_eq!(m.devices["local"]["online"], true);
    assert!(m.devices["local"].get("error").is_none());
    assert!(!m.dirty);
}

#[test]
fn dedup_and_resumed_session_do_not_alert() {
    let mut m = Monitor {
        enabled: true,
        ..Default::default()
    };
    let e = |id, event, seq| json!({"id":id,"tool":"codex","session_id":"s","hook":event,"sequence":seq});
    record(
        &mut m,
        "pc".into(),
        "pc",
        vec![e("a", "PermissionRequest", 1), e("b", "PostToolUse", 2)],
    );
    assert!(m.alerts.is_empty());
    record(&mut m, "pc".into(), "pc", vec![e("c", "Stop", 3)]);
    assert_eq!(m.alerts.len(), 1);
    record(&mut m, "pc".into(), "pc", vec![e("c", "Stop", 3)]);
    assert_eq!(m.alerts.len(), 1);
}
