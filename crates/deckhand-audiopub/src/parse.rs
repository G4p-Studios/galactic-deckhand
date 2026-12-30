//! Reading AudioPub's page data. It is SvelteKit's `__data.json`, in the
//! "devalue" encoding: each part of the page is a flat list whose first
//! entry is the root, and every value inside an object or list is the
//! position of the real value in that same list.

use deckhand_core::{Message, MessageKind, Source};
use serde_json::{Map, Value};

use crate::Error;

/// A live stream's title and chat, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Room {
    pub title: String,
    pub chat: Vec<Message>,
}

/// The id of the stream `name` has live, from the home page's data.
pub fn find_live(home: &Value, name: &str) -> Option<String> {
    let data = page_data(home);
    let stream = streams(&data).find(|stream| {
        text(&stream["user"], "name").to_lowercase() == name.to_lowercase()
    })?;
    Some(text(stream, "id").to_string()).filter(|id| !id.is_empty())
}

/// The usernames of everyone live, from the home page's data.
pub fn live_names(home: &Value) -> Vec<String> {
    let data = page_data(home);
    streams(&data)
        .map(|stream| text(&stream["user"], "name").to_string())
        .collect()
}

fn streams(data: &Map<String, Value>) -> impl Iterator<Item = &Value> {
    data.get("streams").and_then(Value::as_array).into_iter().flatten()
}

/// A stream's page. `None` if the stream is over, when the page sends
/// visitors elsewhere.
pub fn parse_room(body: &Value) -> Result<Option<Room>, Error> {
    if body["type"] == "redirect" {
        return Ok(None);
    }
    let problem = body["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|node| node["type"] == "error");
    if let Some(node) = problem {
        if node["status"] == 404 {
            return Ok(None);
        }
        let message = node["error"]["message"].as_str().unwrap_or("it reported an error");
        return Err(Error::Malformed(message.to_string()));
    }
    let data = page_data(body);
    let Some(stream) = data.get("stream").filter(|stream| stream.is_object()) else {
        return Err(Error::Malformed("there was no stream in it".to_string()));
    };
    if text(stream, "state") == "finished" {
        return Ok(None);
    }
    let broadcaster = text(&stream["user"], "id");
    let mut chat: Vec<Message> = data
        .get("chats")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|chat| message(chat, broadcaster))
        .collect();
    chat.sort_by_key(|message| message.timestamp_secs);
    Ok(Some(Room {
        title: text(stream, "title").to_string(),
        chat,
    }))
}

fn message(chat: &Value, broadcaster: &str) -> Option<Message> {
    let (id, content, user) = (text(chat, "id"), text(chat, "content"), &chat["user"]);
    if id.is_empty() || content.is_empty() {
        return None;
    }
    let author = match text(user, "displayName") {
        "" => text(user, "name"),
        name => name,
    };
    let kind = if !broadcaster.is_empty() && text(user, "id") == broadcaster {
        MessageKind::Owner
    } else if user["isVerified"] == true {
        MessageKind::Verified
    } else {
        MessageKind::Chat
    };
    // In milliseconds.
    let sent = chat["createdAt"].as_u64().unwrap_or(0) / 1000;
    Some(Message::new(id, Source::AudioPub, author, content, kind, sent))
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value.get(name).and_then(Value::as_str).unwrap_or("")
}

/// Merges the data of every part of the page into one object.
fn page_data(body: &Value) -> Map<String, Value> {
    let mut merged = Map::new();
    for node in body["nodes"].as_array().into_iter().flatten() {
        if let Some(data) = node["data"].as_array() {
            if let Value::Object(map) = hydrate(data, 0, 0) {
                merged.extend(map);
            }
        }
    }
    merged
}

fn hydrate(data: &[Value], index: i64, depth: u32) -> Value {
    // Below zero are devalue's undefined, NaN and holes.
    if index < 0 || depth > 64 {
        return Value::Null;
    }
    let follow = |value: &Value| hydrate(data, value.as_i64().unwrap_or(-1), depth + 1);
    match data.get(index as usize) {
        Some(Value::Object(map)) => {
            Value::Object(map.iter().map(|(key, value)| (key.clone(), follow(value))).collect())
        }
        Some(Value::Array(items)) => match items.first() {
            // A string first is the name of a type, such as ["Date", "2026-..."].
            Some(Value::String(tag)) if tag == "Date" => {
                items.get(1).cloned().unwrap_or(Value::Null)
            }
            Some(Value::String(_)) => Value::Null,
            _ => Value::Array(items.iter().map(follow).collect()),
        },
        Some(other) => other.clone(),
        None => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Encodes a page as AudioPub would.
    fn page(root: Value) -> Value {
        fn add(value: &Value, data: &mut Vec<Value>) -> usize {
            let at = data.len();
            data.push(Value::Null);
            data[at] = match value {
                Value::Object(map) => Value::Object(
                    map.iter().map(|(k, v)| (k.clone(), json!(add(v, data)))).collect(),
                ),
                Value::Array(items) => {
                    Value::Array(items.iter().map(|v| json!(add(v, data))).collect())
                }
                plain => plain.clone(),
            };
            at
        }
        let mut data = Vec::new();
        add(&root, &mut data);
        let layout = json!({ "type": "data", "data": [{ "user": 1 }, null] });
        json!({ "type": "data", "nodes": [layout, { "type": "data", "data": data }] })
    }

    fn user(id: &str, verified: bool) -> Value {
        json!({ "id": id, "name": id, "displayName": id.to_uppercase(), "isVerified": verified })
    }

    #[test]
    fn finds_who_is_live_whatever_the_capitals() {
        let home = page(json!({ "streams": [
            { "id": "s1", "user": user("amy", false) },
            { "id": "s2", "user": user("Ben", false) },
        ] }));
        assert_eq!(find_live(&home, "ben").as_deref(), Some("s2"));
        assert_eq!(find_live(&home, "carl"), None);
        assert_eq!(live_names(&home), ["amy", "Ben"]);
        assert_eq!(find_live(&json!({}), "ben"), None);
    }

    #[test]
    fn a_room_has_its_chat_in_order_with_who_said_it() {
        let chat = |id: &str, by: Value, at: u64| {
            json!({ "id": id, "content": format!("says {id}"), "createdAt": at, "user": by })
        };
        let room = parse_room(&page(json!({
            "stream": { "id": "s", "title": "Ambient", "state": "active", "user": user("host", true) },
            "chats": [
                chat("3", user("host", true), 3000),
                chat("1", user("amy", false), 1000),
                chat("2", user("ben", true), 2000),
            ],
        })))
        .unwrap()
        .unwrap();
        assert_eq!(room.title, "Ambient");
        let chat: Vec<_> = room
            .chat
            .iter()
            .map(|m| (m.author.as_str(), m.text.as_str(), m.kind, m.timestamp_secs))
            .collect();
        assert_eq!(
            chat,
            [
                ("AMY", "says 1", MessageKind::Chat, 1),
                ("BEN", "says 2", MessageKind::Verified, 2),
                ("HOST", "says 3", MessageKind::Owner, 3),
            ]
        );
    }

    #[test]
    fn a_stream_that_is_over_is_not_an_error() {
        assert_eq!(parse_room(&json!({ "type": "redirect", "location": "/" })), Ok(None));
        let finished = page(json!({ "stream": { "id": "s", "state": "finished" }, "chats": [] }));
        assert_eq!(parse_room(&finished), Ok(None));
        let missing = json!({ "nodes": [{ "type": "error", "status": 404 }] });
        assert_eq!(parse_room(&missing), Ok(None));
    }

    #[test]
    fn nonsense_is_an_error_and_never_a_panic() {
        for body in [
            json!(null),
            json!({ "nodes": [{ "type": "error", "status": 500, "error": { "message": "Oops" } }] }),
            json!({ "nodes": [{ "data": [{ "stream": 0 }] }] }),
            json!({ "nodes": [{ "data": [[0]] }] }),
        ] {
            let result = parse_room(&body);
            assert!(!matches!(result, Ok(None)), "{body}");
        }
    }
}
