//! The payload each option becomes, with the keys of Apple's "Generating a remote notification".

use laravel::time::Timestamp;
use laravel_push_notifications::{ApnsMessage, InterruptionLevel};
use serde_json::json;

fn everything() -> ApnsMessage {
    ApnsMessage::new()
        .title("Assigned to you")
        .subtitle("Shopping")
        .body("Buy milk")
        .badge(3)
        .sound("default")
        .thread_id("list-42")
        .category("TASK")
        .interruption_level(InterruptionLevel::TimeSensitive)
        .relevance_score(0.8)
        .mutable_content()
        .content_available()
        .data("task_id", 42)
        .data("list", json!({ "id": 42, "name": "Shopping" }))
        .priority(5)
        .expires_at("2026-12-21T09:00:00Z".parse::<Timestamp>().unwrap())
        .collapse_id("list-42")
        .topic("com.example.family.watchkitapp")
}

#[test]
fn every_option_is_the_key_apple_documents() {
    assert_eq!(
        everything().payload(),
        json!({
            "aps": {
                "alert": { "title": "Assigned to you", "subtitle": "Shopping", "body": "Buy milk" },
                "badge": 3,
                "sound": "default",
                "thread-id": "list-42",
                "category": "TASK",
                "content-available": 1,
                "mutable-content": 1,
                "interruption-level": "time-sensitive",
                "relevance-score": 0.8,
            },
            "task_id": 42,
            "list": { "id": 42, "name": "Shopping" },
        })
    );
}

#[test]
fn interruption_levels_are_apples_names() {
    for (level, name) in [
        (InterruptionLevel::Passive, "passive"),
        (InterruptionLevel::Active, "active"),
        (InterruptionLevel::TimeSensitive, "time-sensitive"),
        (InterruptionLevel::Critical, "critical"),
    ] {
        let message = ApnsMessage::new()
            .body("Buy milk")
            .interruption_level(level);

        assert_eq!(message.payload()["aps"]["interruption-level"], name);
    }
}

#[test]
fn a_background_push_only_wakes_the_app() {
    assert_eq!(
        ApnsMessage::background().data("sync", true).payload(),
        json!({ "aps": { "content-available": 1 }, "sync": true })
    );
}

#[test]
fn a_string_is_a_push_with_that_body() {
    let expected = json!({ "aps": { "alert": { "body": "Buy milk" } } });

    assert_eq!(ApnsMessage::from("Buy milk").payload(), expected);
    assert_eq!(ApnsMessage::from("Buy milk".to_owned()).payload(), expected);
}

/// The framework's queued job stores the message, so a worker sends what the code built.
#[test]
fn a_message_survives_the_queue() {
    let message = everything();
    let stored = serde_json::to_string(&message).unwrap();

    assert_eq!(
        serde_json::from_str::<ApnsMessage>(&stored).unwrap(),
        message
    );
    assert_eq!(
        serde_json::from_str::<ApnsMessage>("{}").unwrap(),
        ApnsMessage::new(),
        "a field added later reads as unset in a job queued before it"
    );
}
