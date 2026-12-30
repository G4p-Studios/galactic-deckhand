//! AudioPub live chat source for Galactic Deckhand.
//!
//! Reads the chat of a live stream on audiopub.site, the streamer's own
//! or anyone's. No sign in is needed to read.
//!
//! Rules:
//! - Follow a person by username, or one stream by its link. A person who
//!   isn't live yet is waited for, so Deckhand can be started first.
//! - The stream's page data is asked for every few seconds. AudioPub also
//!   has a live feed of events, but whoever holds it open is counted as a
//!   listener, and a chat reader isn't one.
//! - Joining doesn't read out what was said before.
//! - A message that disappears from the chat was deleted, and is passed on
//!   as that.
//! - Failures back off and surface as events, never panics.
//!
//! How AudioPub answers was worked out for Pubseed, whose decoder for
//! SvelteKit's data format is used here.

pub mod parse;

use std::collections::HashSet;
use std::fmt;
use std::time::Duration;

use deckhand_core::Message;

pub use parse::{find_live, parse_room, Room};

const SITE: &str = "https://audiopub.site";
const CHAT_INTERVAL: Duration = Duration::from_secs(5);
/// Between looks at who is live, while waiting for someone.
const WAIT_INTERVAL: Duration = Duration::from_secs(20);
const LONGEST_BACKOFF: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioPubEvent {
    /// The chat is being followed. Sent once, with the stream's title.
    Joined(String),
    /// The person isn't live yet. Sent once.
    Waiting,
    Message(Message),
    MessageDeleted(String),
    /// Network or server hiccup. Polling continues with backoff.
    ConnectionProblem {
        message: String,
        retry_in: Duration,
    },
    /// The stream is over, or the link was to one that was.
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// What was typed is neither a username nor a stream's link.
    BadTarget(String),
    Http(String),
    Malformed(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BadTarget(m) => write!(f, "{m}"),
            Error::Http(m) => write!(f, "network: {m}"),
            Error::Malformed(m) => write!(f, "AudioPub's answer: {m}"),
        }
    }
}

impl std::error::Error for Error {}

/// Whose chat to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// By username, without the @.
    Person(String),
    /// By stream id.
    Stream(String),
}

/// Understands a username, with or without an @, or a link to a stream.
pub fn target_from(typed: &str) -> Result<Target, Error> {
    let typed = typed.trim();
    let plain = |text: &str| {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if let Some((_, rest)) = typed.split_once("/live/") {
        let id = rest.split(['/', '?', '#']).next().unwrap_or("");
        if plain(id) {
            return Ok(Target::Stream(id.to_string()));
        }
    }
    let name = typed.strip_prefix('@').unwrap_or(typed);
    if plain(name) {
        return Ok(Target::Person(name.to_string()));
    }
    Err(Error::BadTarget(format!(
        "{typed:?} isn't an AudioPub username or a link to a live stream there."
    )))
}

/// Follows one stream's chat. Blocking; run it on its own thread and send
/// the events to the app.
pub struct AudioPubSource {
    agent: ureq::Agent,
    site: String,
    target: Target,
    /// The stream, once it's known.
    stream: Option<String>,
    joined: bool,
    told_waiting: bool,
    ended: bool,
    failures: u32,
    /// The ids in the chat when it was last asked for, oldest first.
    shown: Vec<String>,
    /// Every id there has been, so nothing is read twice.
    seen: HashSet<String>,
}

impl AudioPubSource {
    pub fn new(target: Target) -> Self {
        Self::at(SITE, target)
    }

    fn at(site: &str, target: Target) -> Self {
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .tls_config(tls)
            .build()
            .new_agent();
        Self {
            agent,
            site: site.to_string(),
            stream: match &target {
                Target::Stream(id) => Some(id.clone()),
                Target::Person(_) => None,
            },
            target,
            joined: false,
            told_waiting: false,
            ended: false,
            failures: 0,
            shown: Vec::new(),
            seen: HashSet::new(),
        }
    }

    pub fn is_ended(&self) -> bool {
        self.ended
    }

    /// One look. Returns events oldest first, and how long to wait before
    /// the next. The caller does the waiting so the app can stop promptly.
    pub fn poll_once(&mut self) -> (Vec<AudioPubEvent>, Duration) {
        if self.ended {
            return (Vec::new(), CHAT_INTERVAL);
        }
        match self.look() {
            Ok(answer) => {
                self.failures = 0;
                answer
            }
            Err(error) => {
                let retry_in = CHAT_INTERVAL
                    .saturating_mul(1 << self.failures.min(4))
                    .min(LONGEST_BACKOFF);
                self.failures += 1;
                let problem = AudioPubEvent::ConnectionProblem {
                    message: error.to_string(),
                    retry_in,
                };
                (vec![problem], retry_in)
            }
        }
    }

    fn look(&mut self) -> Result<(Vec<AudioPubEvent>, Duration), Error> {
        if self.stream.is_none() {
            if let Target::Person(name) = &self.target {
                self.stream = find_live(&self.data("")?, name);
            }
        }
        let Some(stream) = &self.stream else {
            let first = !std::mem::replace(&mut self.told_waiting, true);
            let events = if first { vec![AudioPubEvent::Waiting] } else { Vec::new() };
            return Ok((events, WAIT_INTERVAL));
        };
        let room = parse_room(&self.data(&format!("/live/{stream}"))?)?;
        Ok((self.take_in(room), CHAT_INTERVAL))
    }

    /// Works out what's changed in the chat.
    fn take_in(&mut self, room: Option<Room>) -> Vec<AudioPubEvent> {
        let Some(room) = room else {
            self.ended = true;
            return vec![AudioPubEvent::Ended];
        };
        let ids: Vec<String> = room.chat.iter().map(|message| message.id.clone()).collect();
        let mut events = Vec::new();
        if !self.joined {
            self.joined = true;
            self.seen.extend(ids.iter().cloned());
            events.push(AudioPubEvent::Joined(room.title));
        }
        // Only a gap means a deletion. The oldest may just have scrolled off
        // the end of what AudioPub sends.
        let oldest_left = self.shown.iter().position(|id| ids.contains(id));
        let gone = match oldest_left {
            Some(start) => &self.shown[start..],
            None if ids.is_empty() => &self.shown[..],
            None => &[],
        };
        events.extend(
            gone.iter()
                .filter(|id| !ids.contains(id))
                .map(|id| AudioPubEvent::MessageDeleted(id.clone())),
        );
        for message in room.chat {
            if self.seen.insert(message.id.clone()) {
                events.push(AudioPubEvent::Message(message));
            }
        }
        self.shown = ids;
        events
    }

    fn data(&self, path: &str) -> Result<serde_json::Value, Error> {
        let mut response = self
            .agent
            .get(format!("{}{path}/__data.json", self.site))
            .header("Accept", "application/json")
            .call()
            .map_err(|e| match e {
                ureq::Error::StatusCode(404) => Error::Malformed("there's no such stream".into()),
                other => Error::Http(other.to_string()),
            })?;
        let body = response
            .body_mut()
            .read_to_string()
            .map_err(|e| Error::Http(e.to_string()))?;
        serde_json::from_str(&body).map_err(|e| Error::Malformed(format!("not JSON: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deckhand_core::{MessageKind, Source};

    fn message(id: &str) -> Message {
        Message::new(id, Source::AudioPub, "Someone", id, MessageKind::Chat, 0)
    }

    fn room(ids: &[&str]) -> Option<Room> {
        Some(Room {
            title: "A stream".into(),
            chat: ids.iter().map(|id| message(id)).collect(),
        })
    }

    fn deleted(id: &str) -> AudioPubEvent {
        AudioPubEvent::MessageDeleted(id.into())
    }

    #[test]
    fn usernames_and_links_are_understood() {
        let person = |name: &str| Ok(Target::Person(name.into()));
        assert_eq!(target_from(" alex "), person("alex"));
        assert_eq!(target_from("@alex_c"), person("alex_c"));
        for link in ["https://audiopub.site/live/64fe-9e5b", "audiopub.site/live/64fe-9e5b/?x=1"] {
            assert_eq!(target_from(link), Ok(Target::Stream("64fe-9e5b".into())));
        }
        for wrong in ["", "@", "two words", "https://audiopub.site/listen/1"] {
            assert!(target_from(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn joining_is_quiet_and_then_each_message_comes_once() {
        let mut source = AudioPubSource::new(Target::Stream("1".into()));
        let joined = AudioPubEvent::Joined("A stream".into());
        assert_eq!(source.take_in(room(&["old"])), [joined]);
        assert_eq!(
            source.take_in(room(&["old", "new"])),
            [AudioPubEvent::Message(message("new"))]
        );
        assert_eq!(source.take_in(room(&["old", "new"])), []);
    }

    #[test]
    fn a_gap_is_a_deletion_and_scrolling_off_is_not() {
        let mut source = AudioPubSource::new(Target::Stream("1".into()));
        source.take_in(room(&["a", "b", "c"]));
        assert_eq!(source.take_in(room(&["a", "c"])), [deleted("b")]);
        assert_eq!(
            source.take_in(room(&["c", "d"])),
            [AudioPubEvent::Message(message("d"))],
            "a scrolled off"
        );
        assert_eq!(source.take_in(room(&["c"])), [deleted("d")]);
        assert_eq!(source.take_in(room(&[])), [deleted("c")]);
    }

    #[test]
    fn the_end_is_the_end() {
        let mut source = AudioPubSource::new(Target::Stream("1".into()));
        source.take_in(room(&[]));
        assert_eq!(source.take_in(None), [AudioPubEvent::Ended]);
        assert!(source.is_ended());
        assert_eq!(source.poll_once().0, []);
    }

    #[test]
    fn trouble_backs_off() {
        // Not an address, so it fails at once.
        let mut source = AudioPubSource::at("http://[", Target::Person("alex".into()));
        let waits: Vec<Duration> = (0..6).map(|_| source.poll_once().1).collect();
        assert_eq!(waits.iter().map(Duration::as_secs).collect::<Vec<_>>(), [5, 10, 20, 40, 60, 60]);
    }

    #[test]
    #[ignore = "needs the internet"]
    fn the_real_site_says_who_is_not_live() {
        let mut source = AudioPubSource::new(Target::Person("nobody.has.this.name".into()));
        assert_eq!(source.poll_once().0, [AudioPubEvent::Waiting]);
        assert_eq!(source.poll_once().0, [], "it's only said once");
        let mut source = AudioPubSource::new(Target::Stream("not-a-stream".into()));
        let (events, _) = source.poll_once();
        println!("{events:?}");
        assert_eq!(events.len(), 1);
        assert!(!matches!(events[0], AudioPubEvent::Joined(_)));
    }

    /// Joins whatever is live, if anything is.
    #[test]
    #[ignore = "needs the internet and somebody live"]
    fn a_real_stream_can_be_joined() {
        let home = AudioPubSource::new(Target::Person("x".into())).data("").unwrap();
        let live = parse::live_names(&home);
        println!("live now: {live:?}");
        let Some(name) = live.first() else { return };
        let mut source = AudioPubSource::new(Target::Person(name.clone()));
        let (events, _) = source.poll_once();
        println!("{events:?}");
        assert!(matches!(events[..], [AudioPubEvent::Joined(_)]));
    }
}
