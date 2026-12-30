//! YouTube live chat source for Galactic Deckhand.
//!
//! Reads live chat through InnerTube, the internal API behind
//! YouTube's own web client. Reading needs no sign in and uses no
//! YouTube Data API quota. Posting, pinning and moderating are a
//! separate optional module behind OAuth, built later.
//!
//! How it works:
//!
//! 1. Fetch `youtube.com/live_chat?is_popout=1&v=VIDEO_ID`.
//! 2. Take the InnerTube API key, request context and continuation
//!    token from the page, preferring the Live chat feed token over
//!    Top chat so every message arrives.
//! 3. Poll `youtubei/v1/live_chat/get_live_chat` with the token.
//!    Each response carries new actions and the next token, plus the
//!    interval YouTube recommends waiting before asking again.
//! 4. Map actions to core messages: chat, Super Chats, memberships,
//!    moderator and owner badges, deletions and bans.
//!
//! Robustness rules, because InnerTube is undocumented and changes
//! without notice: unknown actions are ignored and counted, malformed
//! JSON becomes an error event, failures reconnect with backoff and
//! eventually refetch the page for a fresh token, and message ids are
//! deduped so reconnects do not repeat chat. Nothing here panics on
//! data from the network.

pub mod parse;

use deckhand_core::Message;
use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use parse::{parse_actions, parse_live_chat_page, parse_poll_response, ChatMode, PageData, ParsedBatch};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
    AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_SEEN_IDS: usize = 5000;
/// Refetch the live chat page after this many failed polls in a row.
/// A stale continuation token is the usual cause.
const REBOOTSTRAP_AFTER_FAILURES: u32 = 3;
/// Chat sent this long before joining is still worth hearing.
const JUST_BEFORE_JOINING_SECS: u64 = 30;

/// One thing that happened in chat, or to the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatEvent {
    Message(Message),
    /// One message was deleted by a moderator or the author.
    MessageDeleted {
        message_id: String,
        reason: Option<String>,
    },
    /// Every message by this author was deleted: a ban or timeout.
    AuthorMessagesDeleted {
        channel_id: String,
        reason: Option<String>,
    },
    /// The connection hiccuped. The poller keeps trying with backoff;
    /// this is for status announcements, not a fatal error.
    ConnectionProblem {
        message: String,
        retry_in: Duration,
    },
    /// YouTube stopped giving continuation tokens. Chat is over,
    /// usually because the stream ended.
    Ended,
}

#[derive(Debug)]
pub enum Error {
    /// The live chat page did not contain what we need.
    Page(String),
    /// InnerTube answered with an error object.
    InnerTube(String),
    /// Network or HTTP failure.
    Http(String),
    /// The video id or URL could not be understood.
    BadVideoId(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Page(message) => write!(f, "live chat page: {message}"),
            Error::InnerTube(message) => write!(f, "InnerTube: {message}"),
            Error::Http(message) => write!(f, "network: {message}"),
            Error::BadVideoId(message) => write!(f, "video id: {message}"),
        }
    }
}

impl std::error::Error for Error {}

/// Extract a video id from a bare id or a YouTube URL: watch, live,
/// embed, shorts and youtu.be forms.
pub fn video_id_from(input: &str) -> Result<String, Error> {
    let input = input.trim();
    if is_video_id(input) {
        return Ok(input.to_string());
    }

    // watch?v=ID and other query forms.
    if let Some(query_start) = input.find('?') {
        for pair in input[query_start + 1..].split('&') {
            if let Some(value) = pair.strip_prefix("v=") {
                let id = value.split(['#', '/']).next().unwrap_or("");
                if is_video_id(id) {
                    return Ok(id.to_string());
                }
            }
        }
    }

    // Path forms: youtu.be/ID, /live/ID, /embed/ID, /shorts/ID, /v/ID.
    for marker in ["youtu.be/", "/live/", "/embed/", "/shorts/", "/v/"] {
        if let Some(start) = input.find(marker) {
            let rest = &input[start + marker.len()..];
            let id = rest
                .split(['?', '#', '/', '&'])
                .next()
                .unwrap_or("");
            if is_video_id(id) {
                return Ok(id.to_string());
            }
        }
    }

    Err(Error::BadVideoId(format!(
        "could not find a video id in {input:?}. Paste a YouTube live stream link."
    )))
}

fn is_video_id(text: &str) -> bool {
    text.len() == 11
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Exponential backoff with a cap. Deterministic, so it is testable;
/// the poller adds no randomness of its own.
#[derive(Debug, Clone)]
pub struct Backoff {
    attempt: u32,
    base: Duration,
    max: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new(Duration::from_secs(1), Duration::from_secs(60))
    }
}

impl Backoff {
    pub fn new(base: Duration, max: Duration) -> Self {
        Self {
            attempt: 0,
            base,
            max,
        }
    }

    /// Delay before the next retry, doubling each time up to the cap.
    pub fn next_delay(&mut self) -> Duration {
        let shift = self.attempt.min(16);
        let delay = self
            .base
            .checked_mul(1u32 << shift)
            .unwrap_or(self.max)
            .min(self.max);
        self.attempt = self.attempt.saturating_add(1);
        delay
    }

    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    pub fn attempts(&self) -> u32 {
        self.attempt
    }
}

/// Options for connecting.
#[derive(Debug, Clone)]
pub struct ConnectOptions {
    pub mode: ChatMode,
    /// Emit the recent messages already on the page. Off by default:
    /// joining a stream should not read out the backlog. Their ids
    /// are remembered either way, so they are not repeated.
    pub include_initial_messages: bool,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self {
            mode: ChatMode::Live,
            include_initial_messages: false,
        }
    }
}

/// A connected live chat poller. Blocking; run it on its own thread
/// and send events to the app over a channel.
pub struct YouTubeChat {
    agent: ureq::Agent,
    video_id: String,
    options: ConnectOptions,
    api_key: String,
    context: serde_json::Value,
    continuation: Option<String>,
    poll_interval: Duration,
    backoff: Backoff,
    failures: u32,
    ended: bool,
    /// When we joined, until the first poll has been answered. YouTube puts
    /// old chat in that answer too, hours old if the stream is quiet.
    joining_at_secs: Option<u64>,
    seen_ids: HashSet<String>,
    seen_order: VecDeque<String>,
}

impl YouTubeChat {
    /// Connect to a live stream by video id or URL. Returns the
    /// poller and any initial events worth emitting.
    pub fn connect(input: &str, options: ConnectOptions) -> Result<(Self, Vec<ChatEvent>), Error> {
        let video_id = video_id_from(input)?;
        let agent = build_agent();
        let page = fetch_page(&agent, &video_id, options.mode)?;

        let mut chat = Self {
            agent,
            video_id,
            options,
            api_key: page.api_key,
            context: page.context,
            continuation: Some(page.continuation),
            poll_interval: page.poll_interval,
            backoff: Backoff::default(),
            failures: 0,
            ended: false,
            joining_at_secs: Some(now_secs()),
            seen_ids: HashSet::new(),
            seen_order: VecDeque::new(),
        };

        let mut initial = Vec::new();
        for event in page.initial_events {
            if chat.remember(&event) && chat.options.include_initial_messages {
                initial.push(event);
            }
        }
        Ok((chat, initial))
    }

    pub fn video_id(&self) -> &str {
        &self.video_id
    }

    pub fn is_ended(&self) -> bool {
        self.ended
    }

    /// How long to wait before the next poll: the interval YouTube
    /// recommended, or the current backoff delay after failures.
    pub fn next_delay(&self) -> Duration {
        if self.failures > 0 {
            // Peek without advancing: recompute from attempt count.
            let shift = self.backoff.attempts().saturating_sub(1).min(16);
            Duration::from_secs(1)
                .checked_mul(1u32 << shift)
                .unwrap_or(Duration::from_secs(60))
                .min(Duration::from_secs(60))
        } else {
            self.poll_interval
        }
    }

    /// Poll once. Never panics and never returns Err: problems come
    /// back as ConnectionProblem events and the poller recovers on
    /// later calls, refetching the page when failures pile up.
    pub fn poll_once(&mut self) -> Vec<ChatEvent> {
        if self.ended {
            return Vec::new();
        }

        if self.failures >= REBOOTSTRAP_AFTER_FAILURES {
            match fetch_page(&self.agent, &self.video_id, self.options.mode) {
                Ok(page) => {
                    self.api_key = page.api_key;
                    self.context = page.context;
                    self.continuation = Some(page.continuation);
                    self.poll_interval = page.poll_interval;
                    self.failures = 0;
                    self.backoff.reset();
                    for event in &page.initial_events {
                        self.remember(event);
                    }
                }
                Err(error) => return vec![self.problem(error)],
            }
        }

        let Some(continuation) = self.continuation.clone() else {
            self.ended = true;
            return vec![ChatEvent::Ended];
        };

        match self.poll(&continuation) {
            Ok(batch) => {
                self.failures = 0;
                self.backoff.reset();
                if let Some(interval) = batch.poll_interval {
                    self.poll_interval = interval;
                }
                let joining = self.joining_at_secs.take();
                let mut events = Vec::new();
                for event in batch.events {
                    let backlog = !self.options.include_initial_messages
                        && joining.is_some_and(|at| is_from_before(&event, at));
                    if self.remember(&event) && !backlog {
                        events.push(event);
                    }
                }
                match batch.continuation {
                    Some(token) => self.continuation = Some(token),
                    None => {
                        self.continuation = None;
                        self.ended = true;
                        events.push(ChatEvent::Ended);
                    }
                }
                events
            }
            Err(error) => vec![self.problem(error)],
        }
    }

    /// Run the poll loop until chat ends or `should_stop` says stop.
    /// Sleeping is sliced so stopping stays responsive.
    pub fn run(
        &mut self,
        mut should_stop: impl FnMut() -> bool,
        mut on_event: impl FnMut(ChatEvent),
    ) {
        while !self.ended && !should_stop() {
            for event in self.poll_once() {
                on_event(event);
            }
            let mut remaining = self.next_delay();
            while remaining > Duration::ZERO && !self.ended && !should_stop() {
                let slice = remaining.min(Duration::from_millis(100));
                std::thread::sleep(slice);
                remaining -= slice;
            }
        }
    }

    fn poll(&self, continuation: &str) -> Result<ParsedBatch, Error> {
        let url = format!(
            "https://www.youtube.com/youtubei/v1/live_chat/get_live_chat?key={}&prettyPrint=false",
            self.api_key
        );
        let body = serde_json::json!({
            "context": self.context,
            "continuation": continuation,
        });
        let mut response = self
            .agent
            .post(&url)
            .header("User-Agent", USER_AGENT)
            .header("Content-Type", "application/json")
            .header("Origin", "https://www.youtube.com")
            .header("Referer", "https://www.youtube.com/")
            .send_json(&body)
            .map_err(|e| Error::Http(e.to_string()))?;
        let text = response
            .body_mut()
            .read_to_string()
            .map_err(|e| Error::Http(e.to_string()))?;
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| Error::InnerTube(format!("malformed JSON response: {e}")))?;
        parse_poll_response(&value, now_secs())
    }

    fn problem(&mut self, error: Error) -> ChatEvent {
        self.failures = self.failures.saturating_add(1);
        let retry_in = self.backoff.next_delay();
        ChatEvent::ConnectionProblem {
            message: error.to_string(),
            retry_in,
        }
    }

    /// Record a message id. Returns false for duplicates, which are
    /// dropped. Deletions and connection events always pass.
    fn remember(&mut self, event: &ChatEvent) -> bool {
        let ChatEvent::Message(message) = event else {
            return true;
        };
        if self.seen_ids.contains(&message.id) {
            return false;
        }
        self.seen_ids.insert(message.id.clone());
        self.seen_order.push_back(message.id.clone());
        while self.seen_order.len() > MAX_SEEN_IDS {
            if let Some(oldest) = self.seen_order.pop_front() {
                self.seen_ids.remove(&oldest);
            }
        }
        true
    }
}

/// Whether this is chat from well before joining.
fn is_from_before(event: &ChatEvent, joined_at_secs: u64) -> bool {
    matches!(event, ChatEvent::Message(message)
        if message.timestamp_secs + JUST_BEFORE_JOINING_SECS < joined_at_secs)
}

fn fetch_page(agent: &ureq::Agent, video_id: &str, mode: ChatMode) -> Result<PageData, Error> {
    let url = format!("https://www.youtube.com/live_chat?is_popout=1&v={video_id}");
    let mut response = agent
        .get(&url)
        .header("User-Agent", USER_AGENT)
        .header("Accept-Language", "en-GB,en;q=0.9")
        // Skip the consent interstitial YouTube serves some regions.
        .header("Cookie", "SOCS=CAI; CONSENT=YES+cb")
        .call()
        .map_err(|e| Error::Http(e.to_string()))?;
    let html = response
        .body_mut()
        .read_to_string()
        .map_err(|e| Error::Http(e.to_string()))?;
    parse_live_chat_page(&html, mode, now_secs())
}

fn build_agent() -> ureq::Agent {
    // The certificates Windows trusts. Ureq's default is its own list, which
    // Windows' TLS then fails to match, so nothing connects.
    let mut tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier);
    // Respect SSL_CERT_FILE, the standard OpenSSL environment
    // variable. Corporate and filtering proxies that intercept TLS
    // publish their CA bundle this way; without it every connection
    // fails certificate verification on such networks.
    if let Some(roots) = roots_from_ssl_cert_file() {
        tls = tls.root_certs(roots);
    }
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        // Honour HTTPS_PROXY and friends. Streamers on corporate or
        // filtered networks need this, and it costs nothing elsewhere.
        .proxy(ureq::Proxy::try_from_env())
        .tls_config(tls.build())
        .build()
        .new_agent()
}

fn roots_from_ssl_cert_file() -> Option<ureq::tls::RootCerts> {
    let path = std::env::var_os("SSL_CERT_FILE")?;
    let pem = std::fs::read(path).ok()?;
    let certs: Vec<ureq::tls::Certificate<'static>> = ureq::tls::parse_pem(&pem)
        .filter_map(|item| match item {
            Ok(ureq::tls::PemItem::Certificate(cert)) => Some(cert),
            _ => None,
        })
        .collect();
    if certs.is_empty() {
        None
    } else {
        Some(ureq::tls::RootCerts::new_with_certs(&certs))
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_id_forms() {
        let id = "4t4AQ15yj1M";
        assert_eq!(video_id_from(id).unwrap(), id);
        assert_eq!(
            video_id_from("https://www.youtube.com/watch?v=4t4AQ15yj1M&t=10").unwrap(),
            id
        );
        assert_eq!(
            video_id_from("https://youtu.be/4t4AQ15yj1M?si=abc").unwrap(),
            id
        );
        assert_eq!(
            video_id_from("https://www.youtube.com/live/4t4AQ15yj1M").unwrap(),
            id
        );
        assert_eq!(
            video_id_from("https://www.youtube.com/embed/4t4AQ15yj1M").unwrap(),
            id
        );
        assert!(video_id_from("https://example.com/nope").is_err());
        assert!(video_id_from("").is_err());
        assert!(video_id_from("too-short").is_err());
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let mut backoff = Backoff::new(Duration::from_secs(1), Duration::from_secs(60));
        assert_eq!(backoff.next_delay(), Duration::from_secs(1));
        assert_eq!(backoff.next_delay(), Duration::from_secs(2));
        assert_eq!(backoff.next_delay(), Duration::from_secs(4));
        for _ in 0..10 {
            backoff.next_delay();
        }
        assert_eq!(backoff.next_delay(), Duration::from_secs(60));
        backoff.reset();
        assert_eq!(backoff.next_delay(), Duration::from_secs(1));
    }

    #[test]
    fn only_chat_from_well_before_joining_is_backlog() {
        let sent_at = |secs| {
            ChatEvent::Message(Message::new(
                "1",
                deckhand_core::Source::YouTube,
                "Viewer",
                "hello",
                deckhand_core::MessageKind::Chat,
                secs,
            ))
        };
        assert!(is_from_before(&sent_at(1000), 4600), "an hour old");
        assert!(!is_from_before(&sent_at(4590), 4600), "ten seconds old");
        assert!(!is_from_before(&sent_at(4700), 4600), "after joining");
        assert!(!is_from_before(&ChatEvent::Ended, 4600));
    }

    #[test]
    #[ignore = "needs the internet"]
    fn youtube_answers_over_https() {
        // Not a live stream, so there's no chat, but the page loads.
        let result = YouTubeChat::connect("jNQXAC9IVRw", ConnectOptions::default());
        assert!(matches!(result, Err(Error::Page(_))), "{:?}", result.err());
    }
}
