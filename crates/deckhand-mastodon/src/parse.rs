//! Parsing Mastodon notifications into core messages.
//!
//! Works on serde_json values, not rigid structs, so new fields and
//! notification types from a Mastodon upgrade are ignored instead of
//! breaking the reader. Nothing here panics on network data.

use deckhand_core::{Message, MessageKind, Source};
use serde_json::Value;

use crate::Error;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ParsedNotifications {
    /// Mentions and replies, newest first as the API returned them.
    pub messages: Vec<Message>,
    /// Newest notification id in the batch, any type, for since_id.
    pub newest_id: Option<String>,
    /// Favourites, boosts, follows and unknown types seen.
    pub ignored: usize,
}

pub fn parse_notifications(body: &str) -> Result<ParsedNotifications, Error> {
    let value: Value = serde_json::from_str(body)
        .map_err(|e| Error::Parse(format!("not JSON: {e}")))?;
    let Some(notifications) = value.as_array() else {
        // An error object, for example {"error": "..."}.
        if let Some(error) = value.get("error").and_then(Value::as_str) {
            return Err(Error::Parse(error.to_string()));
        }
        return Err(Error::Parse("expected a list of notifications.".into()));
    };

    let mut parsed = ParsedNotifications::default();
    for notification in notifications {
        let Some(id) = notification.get("id").and_then(id_string) else {
            parsed.ignored += 1;
            continue;
        };
        if parsed.newest_id.is_none() {
            parsed.newest_id = Some(id.clone());
        }
        let kind = notification.get("type").and_then(Value::as_str).unwrap_or("");
        if kind != "mention" {
            parsed.ignored += 1;
            continue;
        }
        let Some(status) = notification.get("status").filter(|s| !s.is_null()) else {
            parsed.ignored += 1;
            continue;
        };
        let account = status
            .get("account")
            .or_else(|| notification.get("account"));
        let author = account.map(display_name).unwrap_or_else(|| "Someone".into());
        let text = status
            .get("content")
            .and_then(Value::as_str)
            .map(strip_html)
            .unwrap_or_default();
        if text.is_empty() {
            parsed.ignored += 1;
            continue;
        }
        let is_reply = status
            .get("in_reply_to_id")
            .map(|v| !v.is_null())
            .unwrap_or(false);
        let timestamp = status
            .get("created_at")
            .and_then(Value::as_str)
            .and_then(parse_timestamp)
            .or_else(|| {
                notification
                    .get("created_at")
                    .and_then(Value::as_str)
                    .and_then(parse_timestamp)
            })
            .unwrap_or(0);
        parsed.messages.push(Message::new(
            // Prefix so ids never collide with other sources in the
            // queue dedupe set.
            format!("mastodon-{id}"),
            Source::Mastodon,
            author,
            text,
            if is_reply {
                MessageKind::Reply
            } else {
                MessageKind::Mention
            },
            timestamp,
        ));
    }
    Ok(parsed)
}

/// Notification ids are strings in the API, but some forks send
/// numbers. Accept both.
fn id_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Display name first, then username, then full handle. Never a raw
/// handle when the person set a name.
fn display_name(account: &Value) -> String {
    for key in ["display_name", "username", "acct"] {
        if let Some(name) = account.get(key).and_then(Value::as_str) {
            let name = name.trim();
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    "Someone".to_string()
}

/// Strip status HTML to plain spoken text. Paragraph and line breaks
/// become spaces, tags vanish, entities decode, whitespace collapses.
/// Mention links keep their visible text, so "@alexchapman" survives
/// as words the streamer recognises.
pub fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut chars = html.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '<' => {
                let mut tag = String::new();
                for next in chars.by_ref() {
                    if next == '>' {
                        break;
                    }
                    tag.push(next);
                }
                let tag = tag.trim().trim_start_matches('/').to_ascii_lowercase();
                if tag.starts_with("br") || tag.starts_with('p') {
                    out.push(' ');
                }
            }
            '&' => {
                let mut entity = String::new();
                let mut closed = false;
                let mut trailing_space = false;
                for next in chars.by_ref() {
                    if next == ';' {
                        closed = true;
                        break;
                    }
                    if next.is_whitespace() {
                        trailing_space = true;
                        break;
                    }
                    if entity.len() > 10 {
                        break;
                    }
                    entity.push(next);
                }
                if closed {
                    out.push_str(&decode_entity(&entity));
                } else {
                    out.push('&');
                    out.push_str(&entity);
                    if trailing_space {
                        out.push(' ');
                    }
                }
            }
            _ => out.push(ch),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_entity(entity: &str) -> String {
    match entity {
        "amp" => "&".into(),
        "lt" => "<".into(),
        "gt" => ">".into(),
        "quot" => "\"".into(),
        "apos" | "#39" => "'".into(),
        "nbsp" => " ".into(),
        _ => {
            let code = entity
                .strip_prefix("#x")
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| entity.strip_prefix('#')?.parse::<u32>().ok());
            code.and_then(char::from_u32)
                .map(|ch| ch.to_string())
                .unwrap_or_else(|| format!("&{entity};"))
        }
    }
}

/// Parse an ISO 8601 timestamp like `2026-12-30T05:00:00.000Z` to
/// seconds since the Unix epoch. Hand-rolled to avoid a date
/// dependency for one format; returns None on anything unexpected,
/// and the caller falls back to 0 rather than failing the batch.
pub fn parse_timestamp(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let number = |start: usize, len: usize| -> Option<i64> {
        text.get(start..start + len)?.parse().ok()
    };
    let year = number(0, 4)?;
    let month = number(5, 2)?;
    let day = number(8, 2)?;
    let hour = number(11, 2)?;
    let minute = number(14, 2)?;
    let second = number(17, 2)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Days since epoch, civil date algorithm (Howard Hinnant).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    u64::try_from(seconds).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../tests/fixtures/notifications.json");

    #[test]
    fn mentions_and_replies_parse_others_ignored() {
        let parsed = parse_notifications(FIXTURE).unwrap();
        assert_eq!(parsed.messages.len(), 2);
        assert_eq!(parsed.ignored, 3); // favourite, follow, broken mention
        assert_eq!(parsed.newest_id.as_deref(), Some("1003"));

        let reply = &parsed.messages[0];
        assert_eq!(reply.id, "mastodon-1003");
        assert_eq!(reply.source, Source::Mastodon);
        assert_eq!(reply.kind, MessageKind::Reply);
        assert_eq!(reply.author, "Extra Celestial Chloe");
        assert_eq!(
            reply.text,
            "@alexchapman yes! Galactic Deckhand & snark forever second line"
        );
        assert!(reply.timestamp_secs > 1_700_000_000);

        let mention = &parsed.messages[1];
        assert_eq!(mention.kind, MessageKind::Mention);
        // Empty display name falls back to username, not the handle.
        assert_eq!(mention.author, "ira");
    }

    #[test]
    fn strip_html_keeps_words_decodes_entities() {
        assert_eq!(
            strip_html("<p>fish &amp; chips &lt;3 &#39;quoted&#39;</p><p>next&nbsp;line</p>"),
            "fish & chips <3 'quoted' next line"
        );
        assert_eq!(strip_html("plain & simple"), "plain & simple");
        assert_eq!(strip_html(""), "");
    }

    #[test]
    fn timestamps_parse_and_reject_rubbish() {
        assert_eq!(parse_timestamp("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(parse_timestamp("1970-01-02T00:00:00Z"), Some(86_400));
        assert_eq!(parse_timestamp("2026-12-30T05:00:00.000Z"), Some(1_798_606_800));
        assert_eq!(parse_timestamp("not a date"), None);
        assert_eq!(parse_timestamp("2026-13-40T99:99:99Z"), None);
    }

    #[test]
    fn error_objects_and_rubbish_are_errors_not_panics() {
        assert!(parse_notifications("{\"error\":\"unauthorized\"}").is_err());
        assert!(parse_notifications("not json").is_err());
        assert!(parse_notifications("[]").unwrap().messages.is_empty());
        let parsed = parse_notifications("[{\"id\": 5, \"type\": \"follow\"}]").unwrap();
        assert_eq!(parsed.newest_id.as_deref(), Some("5"));
        assert_eq!(parsed.ignored, 1);
    }
}
