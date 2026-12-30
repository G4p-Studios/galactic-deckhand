use deckhand_core::{MessageKind, Source};
use deckhand_youtube::parse::{
    parse_actions, parse_amount_minor, parse_live_chat_page, parse_poll_response, ChatMode,
};
use deckhand_youtube::ChatEvent;
use std::time::Duration;

const NOW: u64 = 1_798_600_100;

fn fixture(name: &str) -> serde_json::Value {
    let text = match name {
        "text" => include_str!("fixtures/poll_text_messages.json"),
        "paid" => include_str!("fixtures/poll_paid_and_membership.json"),
        "deletions" => include_str!("fixtures/poll_deletions_and_system.json"),
        "ended" => include_str!("fixtures/poll_ended.json"),
        "error" => include_str!("fixtures/poll_error.json"),
        other => panic!("unknown fixture {other}"),
    };
    serde_json::from_str(text).expect("fixture is valid JSON")
}

fn messages(events: &[ChatEvent]) -> Vec<&deckhand_core::Message> {
    events
        .iter()
        .filter_map(|event| match event {
            ChatEvent::Message(message) => Some(message),
            _ => None,
        })
        .collect()
}

#[test]
fn page_extraction_prefers_live_chat_token() {
    let html = include_str!("fixtures/live_chat_page.html");
    let page = parse_live_chat_page(html, ChatMode::Live, NOW).unwrap();
    assert_eq!(page.api_key, "AIzaFixtureKeyForTestsOnly1234567890");
    assert_eq!(page.continuation, "LIVE_CHAT_TOKEN");
    assert_eq!(
        page.context["client"]["clientVersion"],
        "2.20261230.00.00"
    );
    assert_eq!(page.initial_events.len(), 1);
    let initial = messages(&page.initial_events);
    assert_eq!(initial[0].author, "@earlybird");
    // Braces inside chat text must not break JSON extraction.
    assert_eq!(initial[0].text, "already here {before} you connected");
}

#[test]
fn page_extraction_top_chat_token() {
    let html = include_str!("fixtures/live_chat_page.html");
    let page = parse_live_chat_page(html, ChatMode::Top, NOW).unwrap();
    assert_eq!(page.continuation, "TOP_CHAT_TOKEN");
}

#[test]
fn page_without_chat_is_an_error_not_a_panic() {
    let html = "<html><body>Sign in to continue</body></html>";
    assert!(parse_live_chat_page(html, ChatMode::Live, NOW).is_err());
    assert!(parse_live_chat_page("", ChatMode::Live, NOW).is_err());
    assert!(parse_live_chat_page("ytcfg.set({broken", ChatMode::Live, NOW).is_err());
}

#[test]
fn text_messages_badges_and_emoji() {
    let batch = parse_poll_response(&fixture("text"), NOW).unwrap();
    assert_eq!(batch.continuation.as_deref(), Some("NEXT_TOKEN_1"));
    assert_eq!(batch.poll_interval, Some(Duration::from_secs(10)));
    // Placeholder and ticker items are ignored, not events.
    assert_eq!(batch.ignored_actions, 2);

    let messages = messages(&batch.events);
    assert_eq!(messages.len(), 3);

    assert_eq!(messages[0].id, "msg-plain");
    assert_eq!(messages[0].source, Source::YouTube);
    assert_eq!(messages[0].kind, MessageKind::Chat);
    assert_eq!(messages[0].text, "hello from chat wave");
    assert_eq!(messages[0].timestamp_secs, 1_798_600_010);

    assert_eq!(messages[1].kind, MessageKind::Moderator);
    assert_eq!(messages[2].kind, MessageKind::Owner);
}

#[test]
fn verified_badge_is_known_and_a_moderator_stays_a_moderator() {
    let badge = |icon: &str| {
        serde_json::json!({ "liveChatAuthorBadgeRenderer": { "icon": { "iconType": icon } } })
    };
    let kind = |badges: Vec<serde_json::Value>| {
        let action = serde_json::json!({ "addChatItemAction": { "item": {
            "liveChatTextMessageRenderer": {
                "id": "1",
                "authorName": { "simpleText": "Someone" },
                "message": { "runs": [{ "text": "hello" }] },
                "authorBadges": badges,
            },
        } } });
        let (events, _) = parse_actions(&[action], NOW);
        messages(&events)[0].kind
    };
    assert_eq!(kind(vec![badge("VERIFIED")]), MessageKind::Verified);
    assert_eq!(kind(vec![badge("VERIFIED"), badge("MODERATOR")]), MessageKind::Moderator);
    assert_eq!(kind(vec![badge("MODERATOR"), badge("VERIFIED")]), MessageKind::Moderator);
}

#[test]
fn paid_messages_and_memberships() {
    let batch = parse_poll_response(&fixture("paid"), NOW).unwrap();
    assert_eq!(batch.continuation.as_deref(), Some("NEXT_TOKEN_2"));
    assert_eq!(batch.poll_interval, Some(Duration::from_secs(5)));
    assert_eq!(batch.ignored_actions, 0);

    let messages = messages(&batch.events);
    assert_eq!(messages.len(), 5);

    let super_chat = messages[0];
    assert_eq!(super_chat.kind, MessageKind::Donation);
    assert_eq!(super_chat.amount_minor, Some(500));
    assert_eq!(
        super_chat.spoken_text(),
        "@georgewu donated 5.00: keep it up, snark and all"
    );

    let sticker = messages[1];
    assert_eq!(sticker.kind, MessageKind::Donation);
    assert_eq!(sticker.amount_minor, Some(250));
    assert_eq!(sticker.text, "sent a dancing cat sticker");

    let membership = messages[2];
    assert_eq!(membership.kind, MessageKind::Membership);
    assert_eq!(membership.text, "New member. glad to join");

    assert_eq!(messages[3].kind, MessageKind::Membership);
    assert_eq!(messages[3].text, "gifted 5 memberships");
    assert_eq!(messages[4].kind, MessageKind::Membership);
}

#[test]
fn deletions_bans_system_and_unknown_actions() {
    let batch = parse_poll_response(&fixture("deletions"), NOW).unwrap();
    assert_eq!(batch.continuation.as_deref(), Some("NEXT_TOKEN_3"));
    // The invented future action and the broken message are ignored.
    assert_eq!(batch.ignored_actions, 2);

    assert!(matches!(
        &batch.events[0],
        ChatEvent::MessageDeleted { message_id, reason }
            if message_id == "msg-plain"
                && reason.as_deref() == Some("Message deleted by a moderator")
    ));
    assert!(matches!(
        &batch.events[1],
        ChatEvent::MessageDeleted { message_id, reason: None } if message_id == "msg-gone"
    ));
    assert!(matches!(
        &batch.events[2],
        ChatEvent::AuthorMessagesDeleted { channel_id, .. } if channel_id == "UCspammer"
    ));

    let messages = messages(&batch.events);
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].kind, MessageKind::System);
    assert_eq!(messages[0].text, "Slow mode is on");
    assert_eq!(messages[1].kind, MessageKind::System);
    assert_eq!(
        messages[1].text,
        "Pinned message. stream starts in five minutes"
    );
}

#[test]
fn no_continuation_means_chat_ended() {
    let batch = parse_poll_response(&fixture("ended"), NOW).unwrap();
    assert_eq!(batch.continuation, None);
    assert_eq!(messages(&batch.events).len(), 1);
}

#[test]
fn error_response_is_an_error_not_a_panic() {
    let error = parse_poll_response(&fixture("error"), NOW).unwrap_err();
    assert!(error.to_string().contains("INVALID_ARGUMENT"));
}

#[test]
fn malformed_responses_never_panic() {
    for body in [
        serde_json::json!(null),
        serde_json::json!([]),
        serde_json::json!({"continuationContents": null}),
        serde_json::json!({"continuationContents": {"liveChatContinuation": {"actions": [null, 42, "x", {"addChatItemAction": null}]}}}),
    ] {
        let _ = parse_poll_response(&body, NOW);
    }
}

#[test]
fn amount_parsing() {
    assert_eq!(parse_amount_minor("£5.00"), Some(500));
    assert_eq!(parse_amount_minor("$10"), Some(1000));
    assert_eq!(parse_amount_minor("11.99 PLN"), Some(1199));
    assert_eq!(parse_amount_minor("€2,50"), Some(250));
    assert_eq!(parse_amount_minor("¥500"), Some(50000));
    assert_eq!(parse_amount_minor("$1,234.56"), Some(123456));
    assert_eq!(parse_amount_minor(""), None);
    assert_eq!(parse_amount_minor("free"), None);
}

#[test]
fn welcome_boilerplate_is_not_spoken() {
    let actions = vec![serde_json::json!({
        "addChatItemAction": {"item": {"liveChatViewerEngagementMessageRenderer": {
            "id": "welcome-1",
            "message": {"runs": [{"text": "Welcome to live chat! Remember to guard your privacy."}]}
        }}}
    })];
    let (events, ignored) = parse_actions(&actions, NOW);
    assert!(events.is_empty());
    assert_eq!(ignored, 1);
}
