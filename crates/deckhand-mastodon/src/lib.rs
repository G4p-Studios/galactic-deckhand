//! Mastodon mentions and replies source for Galactic Deckhand.
//!
//! Liam's LBot tracks Mastodon replies and mentions in the same list
//! as YouTube chat; Deckhand does the same. This crate polls the
//! notifications endpoint of the streamer's own instance with a user
//! access token, the same kind of token Alex already uses for his
//! Mastodon CLI, and maps mentions and replies to core messages.
//!
//! Rules:
//! - Display names, never raw handles, when the account has one.
//! - Status HTML is stripped to plain text, entities decoded, so
//!   speech and subtitles get words, not markup.
//! - A mention that replies to a status is a Reply; a standalone
//!   mention is a Mention. Both jump ordinary chat in the queue.
//! - Favourites, boosts and follows are counted and ignored for now.
//!   They may earn sounds later; reading them aloud unasked would be
//!   noise. Unknown notification types are ignored the same way.
//! - Dedupe by notification id across reconnects. Polling asks only
//!   for notifications newer than the last one seen.
//! - Failures back off and surface as events, never panics. A 401 or
//!   403 means the token is wrong or revoked; that is reported as
//!   [`MastodonEvent::AuthProblem`] and polling stops, because
//!   retrying a bad token forever helps nobody.
//!
//! The token is supplied by the app from Windows Credential Manager.
//! This crate never stores it, logs it or puts it in an error.

pub mod parse;

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::time::Duration;

use deckhand_core::Message;

pub use parse::{parse_notifications, strip_html, ParsedNotifications};

const MAX_SEEN_IDS: usize = 5000;
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MastodonEvent {
    Message(Message),
    /// Network or server hiccup. Polling continues with backoff.
    ConnectionProblem {
        message: String,
        retry_in: Duration,
    },
    /// Token rejected. Polling stops until the app fixes the token.
    AuthProblem {
        message: String,
    },
}

#[derive(Debug)]
pub enum Error {
    /// Instance URL could not be understood.
    BadInstance(String),
    /// Response was not the JSON shape expected.
    Parse(String),
    Http(String),
    Auth(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BadInstance(m) => write!(f, "Mastodon instance: {m}"),
            Error::Parse(m) => write!(f, "Mastodon response: {m}"),
            Error::Http(m) => write!(f, "network: {m}"),
            Error::Auth(m) => write!(f, "Mastodon sign in: {m}"),
        }
    }
}

impl std::error::Error for Error {}

/// Normalise an instance address to `https://host`, accepting a bare
/// host, a URL, or a handle like `@alexchapman@vee.seedy.cc`.
pub fn instance_base_url(input: &str) -> Result<String, Error> {
    let input = input.trim().trim_end_matches('/');
    if input.is_empty() {
        return Err(Error::BadInstance(
            "empty instance. Enter your Mastodon server, for example vee.seedy.cc.".into(),
        ));
    }
    // Handle form: @user@host or user@host.
    let host = if let Some(rest) = input.strip_prefix('@') {
        rest.rsplit('@').next().unwrap_or(rest)
    } else if input.contains('@') && !input.contains("://") {
        input.rsplit('@').next().unwrap_or(input)
    } else {
        input
    };
    let host = host
        .strip_prefix("https://")
        .or_else(|| host.strip_prefix("http://"))
        .unwrap_or(host);
    let host = host.split('/').next().unwrap_or("");
    if host.is_empty() || !host.contains('.') || host.contains(char::is_whitespace) {
        return Err(Error::BadInstance(format!(
            "could not find a server name in {input:?}. Enter your Mastodon server, for example vee.seedy.cc."
        )));
    }
    Ok(format!("https://{host}"))
}

/// Exponential backoff with a cap, deterministic and testable. Same
/// shape as the YouTube source; duplicated rather than shared until
/// a third source proves the abstraction.
#[derive(Debug, Clone)]
pub struct Backoff {
    attempt: u32,
    base: Duration,
    max: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new(Duration::from_secs(2), Duration::from_secs(120))
    }
}

impl Backoff {
    pub fn new(base: Duration, max: Duration) -> Self {
        Self { attempt: 0, base, max }
    }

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
}

/// Native TLS with the certificates Windows trusts, neither of which is
/// ureq's default, and a timeout so a stalled server can't stop the polling.
fn build_agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .tls_config(tls)
        .build()
        .new_agent()
}

/// A connected notifications poller. Blocking; run it on its own
/// thread and send events to the app over a channel.
pub struct MastodonSource {
    agent: ureq::Agent,
    base_url: String,
    access_token: String,
    poll_interval: Duration,
    backoff: Backoff,
    /// Newest notification id seen, sent as since_id next poll.
    last_seen_id: Option<String>,
    seen_ids: HashSet<String>,
    seen_order: VecDeque<String>,
    stopped: bool,
    /// First poll only establishes the watermark by default, so
    /// starting Deckhand does not read out yesterday's mentions.
    include_existing: bool,
    primed: bool,
}

impl MastodonSource {
    pub fn new(instance: &str, access_token: impl Into<String>) -> Result<Self, Error> {
        Ok(Self {
            agent: build_agent(),
            base_url: instance_base_url(instance)?,
            access_token: access_token.into(),
            poll_interval: DEFAULT_POLL_INTERVAL,
            backoff: Backoff::default(),
            last_seen_id: None,
            seen_ids: HashSet::new(),
            seen_order: VecDeque::new(),
            stopped: false,
            include_existing: false,
            primed: false,
        })
    }

    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval.max(Duration::from_secs(5));
        self
    }

    /// Emit mentions that already exist on the first poll instead of
    /// only new ones. Off by default.
    pub fn with_existing(mut self, include: bool) -> Self {
        self.include_existing = include;
        self
    }

    pub fn poll_interval(&self) -> Duration {
        self.poll_interval
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    fn remember(&mut self, id: &str) -> bool {
        if !self.seen_ids.insert(id.to_string()) {
            return false;
        }
        self.seen_order.push_back(id.to_string());
        while self.seen_order.len() > MAX_SEEN_IDS {
            if let Some(old) = self.seen_order.pop_front() {
                self.seen_ids.remove(&old);
            }
        }
        true
    }

    /// One poll. Returns events oldest first, ready to enqueue, and
    /// how long to wait before polling again. The caller owns the
    /// sleeping so the app can stop promptly.
    pub fn poll_once(&mut self) -> (Vec<MastodonEvent>, Duration) {
        if self.stopped {
            return (Vec::new(), self.poll_interval);
        }
        match self.fetch() {
            Ok(parsed) => {
                self.backoff.reset();
                let mut events = Vec::new();
                let first = !self.primed;
                self.primed = true;
                // Notifications arrive newest first; speak oldest first.
                for message in parsed.messages.into_iter().rev() {
                    if self.remember(&message.id) && (!first || self.include_existing) {
                        events.push(MastodonEvent::Message(message));
                    }
                }
                if let Some(newest) = parsed.newest_id {
                    self.last_seen_id = Some(newest);
                }
                (events, self.poll_interval)
            }
            Err(Error::Auth(message)) => {
                self.stopped = true;
                (vec![MastodonEvent::AuthProblem { message }], self.poll_interval)
            }
            Err(error) => {
                let retry_in = self.backoff.next_delay();
                (
                    vec![MastodonEvent::ConnectionProblem {
                        message: error.to_string(),
                        retry_in,
                    }],
                    retry_in,
                )
            }
        }
    }

    fn fetch(&self) -> Result<ParsedNotifications, Error> {
        let mut url = format!(
            "{}/api/v1/notifications?types[]=mention&limit=40",
            self.base_url
        );
        if let Some(since) = &self.last_seen_id {
            url.push_str(&format!("&since_id={since}"));
        }
        let response = self
            .agent
            .get(&url)
            .header("Authorization", &format!("Bearer {}", self.access_token))
            .header("Accept", "application/json")
            .call();
        match response {
            Ok(mut response) => {
                let body = response
                    .body_mut()
                    .read_to_string()
                    .map_err(|e| Error::Http(e.to_string()))?;
                parse_notifications(&body)
            }
            Err(ureq::Error::StatusCode(401 | 403)) => Err(Error::Auth(
                "Mastodon rejected the access token. Check the token in settings, \
                 it may have been revoked."
                    .into(),
            )),
            Err(ureq::Error::StatusCode(code)) => {
                Err(Error::Http(format!("Mastodon answered HTTP {code}.")))
            }
            Err(error) => Err(Error::Http(error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_urls_normalise() {
        assert_eq!(instance_base_url("vee.seedy.cc").unwrap(), "https://vee.seedy.cc");
        assert_eq!(
            instance_base_url("https://vee.seedy.cc/").unwrap(),
            "https://vee.seedy.cc"
        );
        assert_eq!(
            instance_base_url("@alexchapman@vee.seedy.cc").unwrap(),
            "https://vee.seedy.cc"
        );
        assert!(instance_base_url("").is_err());
        assert!(instance_base_url("not a host").is_err());
        assert!(instance_base_url("localhost").is_err());
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let mut backoff = Backoff::new(Duration::from_secs(2), Duration::from_secs(10));
        assert_eq!(backoff.next_delay(), Duration::from_secs(2));
        assert_eq!(backoff.next_delay(), Duration::from_secs(4));
        assert_eq!(backoff.next_delay(), Duration::from_secs(8));
        assert_eq!(backoff.next_delay(), Duration::from_secs(10));
        backoff.reset();
        assert_eq!(backoff.next_delay(), Duration::from_secs(2));
    }

    #[test]
    #[ignore = "needs the internet"]
    fn a_real_server_refuses_a_wrong_token() {
        let mut source = MastodonSource::new("mastodon.social", "not-a-token").unwrap();
        let (events, _) = source.poll_once();
        assert!(matches!(events[..], [MastodonEvent::AuthProblem { .. }]), "{events:?}");
    }
}
