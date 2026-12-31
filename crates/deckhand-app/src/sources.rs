//! The threads that read chat, one for each source, for as long as a stream
//! runs.

use deckhand_audiopub::{AudioPubEvent, AudioPubSource, Target};
use deckhand_mastodon::{MastodonEvent, MastodonSource};
use deckhand_youtube::{ChatEvent, ConnectOptions, YouTubeChat};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SourceName {
    YouTube,
    AudioPub,
    Mastodon,
}

impl SourceName {
    pub const ALL: [Self; 3] = [Self::YouTube, Self::AudioPub, Self::Mastodon];

    pub fn label(self) -> &'static str {
        match self {
            SourceName::YouTube => "YouTube",
            SourceName::AudioPub => "AudioPub",
            SourceName::Mastodon => "Mastodon",
        }
    }
}

/// A source that's ready to start.
pub enum Source {
    YouTube(String),
    AudioPub(Target),
    Mastodon(MastodonSource),
}

impl Source {
    pub fn name(&self) -> SourceName {
        match self {
            Source::YouTube(_) => SourceName::YouTube,
            Source::AudioPub(_) => SourceName::AudioPub,
            Source::Mastodon(_) => SourceName::Mastodon,
        }
    }

    pub fn start(self, stop: Arc<AtomicBool>, send: impl Fn(SourceEvent) + Send + 'static) {
        match self {
            Source::YouTube(link) => youtube(link, stop, send),
            Source::AudioPub(target) => audiopub(target, stop, send),
            Source::Mastodon(source) => mastodon(source, stop, send),
        }
    }
}

pub enum SourceEvent {
    /// It answered, so it's connected.
    Up,
    /// It answered, but there's nothing to follow yet.
    NotLive,
    /// It's having trouble, and trying again.
    Trouble(String),
    /// It stopped, and won't try again. An empty reason means chat ended.
    Stopped(String),
    Message(deckhand_core::Message),
    Deleted(String),
}

/// Waits, in short steps so the thread can stop promptly.
fn wait(mut time: Duration, stop: &AtomicBool) {
    while time > Duration::ZERO && !stop.load(Ordering::Relaxed) {
        let step = time.min(Duration::from_millis(100));
        std::thread::sleep(step);
        time -= step;
    }
}

fn youtube(link: String, stop: Arc<AtomicBool>, send: impl Fn(SourceEvent) + Send + 'static) {
    std::thread::spawn(move || {
        let mut chat = match YouTubeChat::connect(&link, ConnectOptions::default()) {
            Ok((chat, _)) => chat,
            Err(error) => return send(SourceEvent::Stopped(error.to_string())),
        };
        send(SourceEvent::Up);
        while !stop.load(Ordering::Relaxed) {
            let events = chat.poll_once();
            if !events.iter().any(|e| matches!(e, ChatEvent::ConnectionProblem { .. })) {
                send(SourceEvent::Up);
            }
            for event in events {
                match event {
                    ChatEvent::Message(message) => send(SourceEvent::Message(message)),
                    ChatEvent::MessageDeleted { message_id, .. } => {
                        send(SourceEvent::Deleted(message_id));
                    }
                    // Messages don't carry their author's channel, so there's
                    // no telling which ones these are.
                    ChatEvent::AuthorMessagesDeleted { .. } => {}
                    ChatEvent::ConnectionProblem { message, .. } => {
                        send(SourceEvent::Trouble(message));
                    }
                    ChatEvent::Ended => return send(SourceEvent::Stopped(String::new())),
                }
            }
            wait(chat.next_delay(), &stop);
        }
    });
}

fn audiopub(target: Target, stop: Arc<AtomicBool>, send: impl Fn(SourceEvent) + Send + 'static) {
    std::thread::spawn(move || {
        let mut source = AudioPubSource::new(target);
        // Whether it's following a stream, rather than waiting for one.
        let mut joined = false;
        while !stop.load(Ordering::Relaxed) {
            let (events, delay) = source.poll_once();
            let mut up = true;
            for event in events {
                match event {
                    AudioPubEvent::Joined(_) => joined = true,
                    AudioPubEvent::Waiting => {}
                    AudioPubEvent::Message(message) => send(SourceEvent::Message(message)),
                    AudioPubEvent::MessageDeleted(id) => send(SourceEvent::Deleted(id)),
                    AudioPubEvent::ConnectionProblem { message, .. } => {
                        up = false;
                        send(SourceEvent::Trouble(message));
                    }
                    AudioPubEvent::Ended => return send(SourceEvent::Stopped(String::new())),
                }
            }
            if up {
                send(if joined { SourceEvent::Up } else { SourceEvent::NotLive });
            }
            wait(delay, &stop);
        }
    });
}

fn mastodon(
    mut source: MastodonSource,
    stop: Arc<AtomicBool>,
    send: impl Fn(SourceEvent) + Send + 'static,
) {
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            let (events, delay) = source.poll_once();
            let mut up = true;
            for event in events {
                match event {
                    MastodonEvent::Message(message) => send(SourceEvent::Message(message)),
                    MastodonEvent::ConnectionProblem { message, .. } => {
                        up = false;
                        send(SourceEvent::Trouble(message));
                    }
                    MastodonEvent::AuthProblem { message } => {
                        return send(SourceEvent::Stopped(message));
                    }
                }
            }
            if up {
                send(SourceEvent::Up);
            }
            wait(delay, &stop);
        }
    });
}
