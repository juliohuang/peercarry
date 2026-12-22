use image::ImageEncoder;
use peercarry_core::model::{Entry, EntryKind, Origin};

use crate::menu::{entry_label, group_by_device, render_signature};
use crate::state::{parse_entry_action, pin_item_id, AppState, EntryAction};
use crate::worker::decode_icon;

fn entry(id: &str, pinned: bool) -> Entry {
    Entry {
        id: id.to_string(),
        kind: EntryKind::Text,
        origin: Origin {
            host: "examplehostMacBook-Pro.local".to_string(),
            node_id: "node-1".to_string(),
            addr: "http://100.1.2.3:5199".to_string(),
            os: "macos".to_string(),
        },
        created_at: chrono::Utc::now(),
        text: None,
        blob: None,
        thumb: None,
        files: None,
        preview: "hello world".to_string(),
        pinned,
        size: 11,
        holder: None,
    }
}

#[test]
fn parses_every_entry_action() {
    assert_eq!(
        parse_entry_action("pull:abc"),
        Some((EntryAction::Pull, "abc"))
    );
    assert_eq!(
        parse_entry_action("pin:abc"),
        Some((EntryAction::Pin(true), "abc"))
    );
    assert_eq!(
        parse_entry_action("unpin:abc"),
        Some((EntryAction::Pin(false), "abc"))
    );
    assert_eq!(
        parse_entry_action("send:abc"),
        Some((EntryAction::Send, "abc"))
    );
}

/// "unpin:" must not be mistaken for "pin:" - the two prefixes overlap
/// at the start of the word, and a wrong match would pin when the user
/// asked to unpin.
#[test]
fn unpin_is_not_read_as_pin() {
    let (action, id) = parse_entry_action("unpin:xyz").expect("unpin should parse");
    assert_eq!(action, EntryAction::Pin(false));
    assert_eq!(id, "xyz");
}

#[test]
fn ignores_ids_that_are_not_entry_actions() {
    for id in [
        "capture", "refresh", "quit", "status", "", "pin:", "PULL:abc",
    ] {
        assert_eq!(parse_entry_action(id), None, "{id} should not parse");
    }
}

fn test_png() -> Vec<u8> {
    let mut png = Vec::new();
    let img = image::RgbaImage::from_pixel(400, 200, image::Rgba([200, 30, 30, 255]));
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&img, 400, 200, image::ExtendedColorType::Rgba8)
        .expect("encoding a test png");
    png
}

/// Identical data must produce an identical signature - that is what
/// keeps a refresh from rebuilding (and dismissing) an open menu.
#[test]
fn render_signature_ignores_equal_states() {
    let mut a = AppState::default();
    let mut b = AppState::default();
    a.entries = vec![entry("x", false)];
    b.entries = vec![entry("x", false)];
    assert_eq!(render_signature(&a), render_signature(&b));

    // Any visible change must alter the signature.
    b.entries = vec![entry("x", true)];
    assert_ne!(render_signature(&a), render_signature(&b));
    let c = AppState {
        entries: vec![entry("x", false)],
        status: "pulled text".to_string(),
        ..Default::default()
    };
    assert_ne!(render_signature(&a), render_signature(&c));
    let mut d = AppState {
        entries: vec![entry("x", false)],
        ..Default::default()
    };
    d.thumbs
        .insert("x".to_string(), decode_icon(&test_png()).unwrap());
    assert_ne!(render_signature(&a), render_signature(&d));
}

#[test]
fn pin_id_flips_with_state() {
    assert_eq!(pin_item_id(&entry("abc", false)), "pin:abc");
    assert_eq!(pin_item_id(&entry("abc", true)), "unpin:abc");
}

/// Devices appear by their most recent entry; entries stay newest-first
/// inside their group. Both come for free from a newest-first input.
#[test]
fn groups_entries_by_device_in_activity_order() {
    let base = chrono::Utc::now();
    let mut mac_new = entry("a1", false);
    mac_new.origin.host = "mac".to_string();
    mac_new.created_at = base - chrono::Duration::hours(1);
    let mut legion = entry("b1", false);
    legion.origin.host = "legion".to_string();
    legion.created_at = base - chrono::Duration::hours(2);
    let mut mac_old = entry("a2", false);
    mac_old.origin.host = "mac".to_string();
    mac_old.created_at = base - chrono::Duration::hours(3);

    let groups = group_by_device([&mac_new, &legion, &mac_old]);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].0, "mac");
    assert_eq!(groups[0].1.len(), 2);
    assert_eq!(groups[0].1[0].id, "a1");
    assert_eq!(groups[0].1[1].id, "a2");
    assert_eq!(groups[1].0, "legion");
}

/// The preview has to survive PNG decode and the downscale to menu size;
/// a broken thumbnail should be dropped rather than break the menu.
#[test]
fn decodes_a_png_preview() {
    assert!(decode_icon(&test_png()).is_some());
    assert!(decode_icon(b"definitely not a png").is_none());
}

#[test]
fn label_marks_pinned_and_truncates_host() {
    let plain = entry("abc", false);
    // Host is truncated to 14 columns, ellipsis included.
    assert_eq!(entry_label(&plain), "examplehostMa… · hello world");

    let pinned = entry("abc", true);
    assert!(entry_label(&pinned).starts_with("📌 "));
}
