//! Pure parsing of InnerTube live chat pages and poll responses.
//!
//! Everything here is offline and deterministic: HTML or JSON in,
//! core messages and events out. Unknown action types and malformed
//! entries are ignored and counted, never panicked on. YouTube changes
//! InnerTube without notice, so the parser reads the fields it needs
//! from `serde_json::Value` instead of rigid structs that would fail
//! on the first new field.

use deckhand_core::{Message, MessageKind, Source};
use serde_json::Value;
use std::time::Duration;

use crate::{ChatEvent, Error};

/// Which chat feed to open. Live is every message as it arrives.
/// Top is YouTube's filtered view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChatMode {
    #[default]
    Live,
    Top,
}

/// What the live chat page gives us to start polling.
#[derive(Debug, Clone)]
pub struct PageData {
    pub api_key: String,
    /// InnerTube request context from the page, sent back verbatim.
    pub context: Value,
    pub continuation: String,
    pub poll_interval: Duration,
    /// Recent messages already on the page when we connected.
    pub initial_events: Vec<ChatEvent>,
}

/// One poll response, parsed.
#[derive(Debug, Clone, Default)]
pub struct ParsedBatch {
    pub events: Vec<ChatEvent>,
    /// Token for the next poll. None means YouTube closed the chat.
    pub continuation: Option<String>,
    pub poll_interval: Option<Duration>,
    /// Actions we did not recognise or could not use. Counted so a
    /// sudden rise is visible instead of silent.
    pub ignored_actions: usize,
}

const DEFAULT_POLL: Duration = Duration::from_secs(5);
const MIN_POLL: Duration = Duration::from_millis(500);
const MAX_POLL: Duration = Duration::from_secs(30);

/// Parse the HTML of `youtube.com/live_chat?is_popout=1&v=VIDEO_ID`.
pub fn parse_live_chat_page(html: &str, mode: ChatMode, now_secs: u64) -> Result<PageData, Error> {
    let config = extract_json_after(html, "ytcfg.set(")
        .or_else(|| extract_json_after(html, "ytcfg.set ("));
    let api_key = config
        .as_ref()
        .and_then(|c| c.get("INNERTUBE_API_KEY"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| extract_quoted(html, "\"INNERTUBE_API_KEY\":\""))
        .ok_or_else(|| {
            Error::Page(
                "no InnerTube API key on the live chat page. The stream may not be live, \
                 chat may be disabled, or YouTube served a consent page."
                    .to_string(),
            )
        })?;

    let context = config
        .as_ref()
        .and_then(|c| c.get("INNERTUBE_CONTEXT"))
        .cloned()
        .unwrap_or_else(default_context);

    let initial = extract_json_after(html, "ytInitialData")
        .ok_or_else(|| Error::Page("no ytInitialData on the live chat page".to_string()))?;

    let renderer = find_live_chat_renderer(&initial).ok_or_else(|| {
        Error::Page(
            "no live chat renderer on the page. The stream may not be live or chat is disabled."
                .to_string(),
        )
    })?;

    if renderer
        .get("isReplay")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(Error::Page(
            "this is a chat replay of an ended stream, not a live chat".to_string(),
        ));
    }

    let (continuation, poll_interval) = page_continuation(renderer, mode).ok_or_else(|| {
        Error::Page("no continuation token on the live chat page".to_string())
    })?;

    let mut initial_events = Vec::new();
    let mut ignored = 0;
    if let Some(actions) = renderer.get("actions").and_then(Value::as_array) {
        for action in actions {
            parse_action(action, now_secs, &mut initial_events, &mut ignored);
        }
    }

    Ok(PageData {
        api_key,
        context,
        continuation,
        poll_interval,
        initial_events,
    })
}

/// Parse one `get_live_chat` poll response.
pub fn parse_poll_response(body: &Value, now_secs: u64) -> Result<ParsedBatch, Error> {
    if let Some(error) = body.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown InnerTube error");
        let status = error
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("UNKNOWN");
        return Err(Error::InnerTube(format!("{status}: {message}")));
    }

    let continuation_contents = body
        .get("continuationContents")
        .and_then(|c| c.get("liveChatContinuation"))
        .ok_or_else(|| {
            Error::InnerTube("response has no liveChatContinuation".to_string())
        })?;

    let mut batch = ParsedBatch::default();
    if let Some(actions) = continuation_contents
        .get("actions")
        .and_then(Value::as_array)
    {
        for action in actions {
            parse_action(
                action,
                now_secs,
                &mut batch.events,
                &mut batch.ignored_actions,
            );
        }
    }

    if let Some(continuations) = continuation_contents
        .get("continuations")
        .and_then(Value::as_array)
    {
        for entry in continuations {
            if let Some((token, interval)) = continuation_from_entry(entry) {
                batch.continuation = Some(token);
                batch.poll_interval = Some(interval);
                break;
            }
        }
    }

    Ok(batch)
}

/// Parse a list of actions, for example the initial page actions.
pub fn parse_actions(actions: &[Value], now_secs: u64) -> (Vec<ChatEvent>, usize) {
    let mut events = Vec::new();
    let mut ignored = 0;
    for action in actions {
        parse_action(action, now_secs, &mut events, &mut ignored);
    }
    (events, ignored)
}

fn parse_action(
    action: &Value,
    now_secs: u64,
    events: &mut Vec<ChatEvent>,
    ignored: &mut usize,
) {
    let Some(obj) = action.as_object() else {
        *ignored += 1;
        return;
    };

    if let Some(add) = obj.get("addChatItemAction") {
        match add.get("item").and_then(|item| parse_item(item, now_secs)) {
            Some(event) => events.push(event),
            None => *ignored += 1,
        }
        return;
    }

    // A pinned message arrives as a banner wrapping a text message.
    if let Some(banner) = obj.get("addBannerToLiveChatCommand") {
        let item = banner
            .get("bannerRenderer")
            .and_then(|r| r.get("liveChatBannerRenderer"))
            .and_then(|r| r.get("contents"));
        match item.and_then(|item| parse_item(item, now_secs)) {
            Some(ChatEvent::Message(mut message)) => {
                message.text = format!("Pinned message. {}", message.text);
                message.kind = MessageKind::System;
                events.push(ChatEvent::Message(message));
            }
            _ => *ignored += 1,
        }
        return;
    }

    if let Some(deleted) = obj.get("markChatItemAsDeletedAction") {
        if let Some(id) = deleted.get("targetItemId").and_then(Value::as_str) {
            events.push(ChatEvent::MessageDeleted {
                message_id: id.to_string(),
                reason: deleted
                    .get("deletedStateMessage")
                    .map(runs_text)
                    .filter(|s| !s.is_empty()),
            });
            return;
        }
        *ignored += 1;
        return;
    }

    if let Some(removed) = obj.get("removeChatItemAction") {
        if let Some(id) = removed.get("targetItemId").and_then(Value::as_str) {
            events.push(ChatEvent::MessageDeleted {
                message_id: id.to_string(),
                reason: None,
            });
            return;
        }
        *ignored += 1;
        return;
    }

    // Ban or timeout: every message by this author is deleted.
    if let Some(by_author) = obj.get("markChatItemsByAuthorAsDeletedAction") {
        if let Some(channel) = by_author.get("externalChannelId").and_then(Value::as_str) {
            events.push(ChatEvent::AuthorMessagesDeleted {
                channel_id: channel.to_string(),
                reason: by_author
                    .get("deletedStateMessage")
                    .map(runs_text)
                    .filter(|s| !s.is_empty()),
            });
            return;
        }
        *ignored += 1;
        return;
    }

    // Ticker items duplicate Super Chats and memberships that also
    // arrive as normal items, so they are deliberately not events.
    // Placeholder, panel, tooltip and reaction actions are noise.
    *ignored += 1;
}

fn parse_item(item: &Value, now_secs: u64) -> Option<ChatEvent> {
    let obj = item.as_object()?;

    if let Some(r) = obj.get("liveChatTextMessageRenderer") {
        let author = author_name(r)?;
        let text = r.get("message").map(runs_text).unwrap_or_default();
        if text.is_empty() {
            return None;
        }
        let kind = badge_kind(r).unwrap_or(MessageKind::Chat);
        return Some(ChatEvent::Message(Message::new(
            item_id(r, &author, &text),
            Source::YouTube,
            author,
            text,
            kind,
            timestamp_secs(r, now_secs),
        )));
    }

    if let Some(r) = obj.get("liveChatPaidMessageRenderer") {
        return paid_message(r, now_secs, false);
    }

    if let Some(r) = obj.get("liveChatPaidStickerRenderer") {
        return paid_message(r, now_secs, true);
    }

    if let Some(r) = obj.get("liveChatMembershipItemRenderer") {
        let author = author_name(r)?;
        let mut parts: Vec<String> = Vec::new();
        if let Some(subtext) = r.get("headerSubtext").map(runs_text) {
            if !subtext.is_empty() {
                parts.push(subtext);
            }
        }
        if let Some(message) = r.get("message").map(runs_text) {
            if !message.is_empty() {
                parts.push(message);
            }
        }
        return Some(ChatEvent::Message(Message::new(
            item_id(r, &author, "membership"),
            Source::YouTube,
            author,
            parts.join(". "),
            MessageKind::Membership,
            timestamp_secs(r, now_secs),
        )));
    }

    if let Some(r) = obj.get("liveChatSponsorshipsGiftPurchaseAnnouncementRenderer") {
        let header = r.get("header")?.get("liveChatSponsorshipsHeaderRenderer")?;
        let author = author_name(header).unwrap_or_default();
        let text = header
            .get("primaryText")
            .map(runs_text)
            .unwrap_or_else(|| "gifted memberships".to_string());
        return Some(ChatEvent::Message(Message::new(
            item_id(r, &author, &text),
            Source::YouTube,
            author,
            text,
            MessageKind::Membership,
            timestamp_secs(r, now_secs),
        )));
    }

    if let Some(r) = obj.get("liveChatSponsorshipsGiftRedemptionAnnouncementRenderer") {
        let author = author_name(r)?;
        let text = r
            .get("message")
            .map(runs_text)
            .unwrap_or_else(|| "received a gifted membership".to_string());
        return Some(ChatEvent::Message(Message::new(
            item_id(r, &author, &text),
            Source::YouTube,
            author,
            text,
            MessageKind::Membership,
            timestamp_secs(r, now_secs),
        )));
    }

    // System notices: slow mode changes, chat mode changes, the
    // welcome message. Spoken only if they carry real text.
    for key in [
        "liveChatViewerEngagementMessageRenderer",
        "liveChatModeChangeMessageRenderer",
    ] {
        if let Some(r) = obj.get(key) {
            let text = r
                .get("message")
                .map(runs_text)
                .or_else(|| r.get("text").map(runs_text))
                .unwrap_or_default();
            if text.is_empty() {
                return None;
            }
            // YouTube repeats its welcome boilerplate in poll
            // responses. Nobody needs that read out, twice.
            if text.starts_with("Welcome to live chat!") {
                return None;
            }
            return Some(ChatEvent::Message(Message::new(
                item_id(r, "", &text),
                Source::YouTube,
                "",
                text,
                MessageKind::System,
                timestamp_secs(r, now_secs),
            )));
        }
    }

    // liveChatPlaceholderItemRenderer and anything new YouTube adds.
    None
}

fn paid_message(r: &Value, now_secs: u64, sticker: bool) -> Option<ChatEvent> {
    let author = author_name(r)?;
    let amount_text = r
        .get("purchaseAmountText")
        .map(runs_text)
        .unwrap_or_default();
    let mut text = r.get("message").map(runs_text).unwrap_or_default();
    if sticker {
        let label = r
            .get("sticker")
            .and_then(|s| s.get("accessibility"))
            .and_then(|a| a.get("accessibilityData"))
            .and_then(|a| a.get("label"))
            .and_then(Value::as_str)
            .unwrap_or("a sticker");
        text = if text.is_empty() {
            format!("sent {label}")
        } else {
            format!("sent {label}. {text}")
        };
    }
    let mut message = Message::new(
        item_id(r, &author, &text),
        Source::YouTube,
        author,
        text,
        MessageKind::Donation,
        timestamp_secs(r, now_secs),
    );
    message.amount_minor = parse_amount_minor(&amount_text);
    Some(ChatEvent::Message(message))
}

/// Parse a Super Chat amount like "£5.00", "$10", "11.99 PLN" or
/// "¥500" into hundredths, matching how the core speaks amounts.
/// Returns None when there is no number to read.
pub fn parse_amount_minor(amount_text: &str) -> Option<u64> {
    // Collect the first number, keeping both separator characters.
    let mut raw = String::new();
    let mut seen_digit = false;
    for ch in amount_text.chars() {
        if ch.is_ascii_digit() {
            raw.push(ch);
            seen_digit = true;
        } else if (ch == '.' || ch == ',') && seen_digit {
            raw.push(ch);
        } else if seen_digit && ch != ' ' {
            break;
        }
    }
    if !seen_digit {
        return None;
    }
    let raw = raw.trim_end_matches(['.', ',']);
    // The last separator is the decimal point when what follows it
    // is one or two digits, as in 5.00, 2,50 and 1,234.56. Earlier
    // separators are thousands separators and are dropped. A lone
    // separator followed by three digits, as in 1,234, is thousands.
    let cleaned = match raw.rfind(['.', ',']) {
        Some(last) if (1..=2).contains(&(raw.len() - last - 1)) => {
            let mut out: String = raw[..last].replace(['.', ','], "");
            out.push('.');
            out.push_str(&raw[last + 1..]);
            out
        }
        _ => raw.replace(['.', ','], ""),
    };
    let value: f64 = cleaned.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    Some((value * 100.0).round() as u64)
}

/// Flatten a runs object, simpleText, or plain string into text.
/// Emoji runs become their label or shortcut so they can be spoken.
pub fn runs_text(value: &Value) -> String {
    if let Some(s) = value.as_str() {
        return s.to_string();
    }
    if let Some(s) = value.get("simpleText").and_then(Value::as_str) {
        return s.to_string();
    }
    let mut out = String::new();
    if let Some(runs) = value.get("runs").and_then(Value::as_array) {
        for run in runs {
            if let Some(text) = run.get("text").and_then(Value::as_str) {
                out.push_str(text);
            } else if let Some(emoji) = run.get("emoji") {
                let label = emoji
                    .get("image")
                    .and_then(|i| i.get("accessibility"))
                    .and_then(|a| a.get("accessibilityData"))
                    .and_then(|a| a.get("label"))
                    .and_then(Value::as_str);
                let shortcut = emoji
                    .get("shortcuts")
                    .and_then(Value::as_array)
                    .and_then(|s| s.first())
                    .and_then(Value::as_str);
                if let Some(word) = label.or(shortcut) {
                    if !out.is_empty() && !out.ends_with(' ') {
                        out.push(' ');
                    }
                    out.push_str(word.trim_matches(':'));
                    out.push(' ');
                }
            }
        }
    }
    out.trim().to_string()
}

fn author_name(renderer: &Value) -> Option<String> {
    let name = renderer.get("authorName").map(runs_text)?;
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

fn badge_kind(renderer: &Value) -> Option<MessageKind> {
    let badges = renderer.get("authorBadges")?.as_array()?;
    let mut kind = None;
    for badge in badges {
        let Some(badge) = badge.get("liveChatAuthorBadgeRenderer") else {
            continue;
        };
        let icon = badge
            .get("icon")
            .and_then(|i| i.get("iconType"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let tooltip = badge
            .get("tooltip")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if icon == "OWNER" || tooltip == "owner" {
            return Some(MessageKind::Owner);
        }
        if icon == "MODERATOR" || tooltip == "moderator" {
            kind = Some(MessageKind::Moderator);
        } else if kind.is_none() && (icon.starts_with("VERIFIED") || tooltip == "verified") {
            kind = Some(MessageKind::Verified);
        }
    }
    kind
}

fn item_id(renderer: &Value, author: &str, text: &str) -> String {
    if let Some(id) = renderer.get("id").and_then(Value::as_str) {
        if !id.is_empty() {
            return id.to_string();
        }
    }
    // No id from YouTube. Build a stable fallback so dedupe still
    // works across reconnects.
    let timestamp = renderer
        .get("timestampUsec")
        .and_then(Value::as_str)
        .unwrap_or("");
    format!("yt-fallback-{timestamp}-{author}-{text}")
}

fn timestamp_secs(renderer: &Value, now_secs: u64) -> u64 {
    renderer
        .get("timestampUsec")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .map(|usec| usec / 1_000_000)
        .filter(|secs| *secs > 0)
        .unwrap_or(now_secs)
}

fn find_live_chat_renderer(initial: &Value) -> Option<&Value> {
    // Pop-out live chat page shape.
    if let Some(renderer) = initial
        .get("contents")
        .and_then(|c| c.get("liveChatRenderer"))
    {
        return Some(renderer);
    }
    // Watch page shape, in case the page layout changes back.
    initial
        .get("contents")
        .and_then(|c| c.get("twoColumnWatchNextResults"))
        .and_then(|c| c.get("conversationBar"))
        .and_then(|c| c.get("liveChatRenderer"))
}

fn page_continuation(renderer: &Value, mode: ChatMode) -> Option<(String, Duration)> {
    // The header menu holds separate tokens for Top chat and Live
    // chat. Prefer the requested feed so Live really is every message.
    let wanted = match mode {
        ChatMode::Live => "live chat",
        ChatMode::Top => "top chat",
    };
    let items = renderer
        .get("header")
        .and_then(|h| h.get("liveChatHeaderRenderer"))
        .and_then(|h| h.get("viewSelector"))
        .and_then(|v| v.get("sortFilterSubMenuRenderer"))
        .and_then(|s| s.get("subMenuItems"))
        .and_then(Value::as_array);
    if let Some(items) = items {
        for item in items {
            let title = item
                .get("title")
                .map(runs_text)
                .unwrap_or_default()
                .to_lowercase();
            if title == wanted {
                if let Some(token) = item
                    .get("continuation")
                    .and_then(|c| c.get("reloadContinuationData"))
                    .and_then(|c| c.get("continuation"))
                    .and_then(Value::as_str)
                {
                    return Some((token.to_string(), DEFAULT_POLL));
                }
            }
        }
    }

    let continuations = renderer.get("continuations")?.as_array()?;
    for entry in continuations {
        if let Some(found) = continuation_from_entry(entry) {
            return Some(found);
        }
    }
    None
}

fn continuation_from_entry(entry: &Value) -> Option<(String, Duration)> {
    for wrapper in [
        "invalidationContinuationData",
        "timedContinuationData",
        "reloadContinuationData",
    ] {
        if let Some(data) = entry.get(wrapper) {
            if let Some(token) = data.get("continuation").and_then(Value::as_str) {
                if token.is_empty() {
                    continue;
                }
                let interval = data
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .map(|ms| Duration::from_millis(ms).clamp(MIN_POLL, MAX_POLL))
                    .unwrap_or(DEFAULT_POLL);
                return Some((token.to_string(), interval));
            }
        }
    }
    None
}

fn default_context() -> Value {
    serde_json::json!({
        "client": {
            "clientName": "WEB",
            "clientVersion": "2.20241201.00.00",
            "hl": "en-GB",
            "gl": "GB"
        }
    })
}

/// Extract the first balanced JSON object after a marker in HTML.
/// Handles strings and escapes, so braces inside chat text do not
/// end the object early.
pub fn extract_json_after(html: &str, marker: &str) -> Option<Value> {
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let brace = rest.find('{')?;
    let json = balanced_object(&rest[brace..])?;
    serde_json::from_str(json).ok()
}

fn balanced_object(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'{') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (index, byte) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(&text[..=index]);
                }
            }
            _ => {}
        }
    }
    None
}

fn extract_quoted(html: &str, marker: &str) -> Option<String> {
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find('"')?;
    let value = &rest[..end];
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}
