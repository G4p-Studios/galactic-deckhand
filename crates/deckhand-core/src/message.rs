//! The unified message model. Every source, YouTube, Mastodon, AudioPub,
//! and later Discord, TeamTalk and Telegram via Galactic API, feeds the
//! same shape into the speech queue and the summary scheduler.

/// Where a message came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    YouTube,
    Mastodon,
    AudioPub,
    Discord,
    TeamTalk,
    Telegram,
    /// The bot itself: summaries, answers, announcements.
    Bot,
    Other,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::YouTube => "YouTube",
            Source::Mastodon => "Mastodon",
            Source::AudioPub => "AudioPub",
            Source::Discord => "Discord",
            Source::TeamTalk => "TeamTalk",
            Source::Telegram => "Telegram",
            Source::Bot => "Deckhand",
            Source::Other => "chat",
        }
    }
}

/// What kind of message it is. Drives speech priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MessageKind {
    Chat,
    /// Ordinary chat from someone the source marks as verified.
    Verified,
    Donation,
    Membership,
    Moderator,
    Owner,
    Mention,
    Reply,
    System,
}

/// Speech priority. Higher speaks sooner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    Low = 0,
    Normal = 1,
    High = 2,
    Urgent = 3,
}

impl MessageKind {
    pub fn priority(self) -> Priority {
        match self {
            // Money and the people running the stream jump the queue.
            MessageKind::Donation => Priority::Urgent,
            MessageKind::Owner | MessageKind::Moderator | MessageKind::Membership => {
                Priority::High
            }
            // Someone talking directly to the streamer beats general chat.
            MessageKind::Mention | MessageKind::Reply => Priority::High,
            MessageKind::Chat | MessageKind::Verified => Priority::Normal,
            MessageKind::System => Priority::Low,
        }
    }
}

/// One message from any source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Stable id from the source, used for dedupe across reconnects.
    pub id: String,
    pub source: Source,
    /// Display name, never a raw handle when the source gives a name.
    pub author: String,
    pub text: String,
    pub kind: MessageKind,
    /// Seconds since the Unix epoch, supplied by the caller so the core
    /// stays deterministic and testable.
    pub timestamp_secs: u64,
    /// Donation amount in minor units, for example pence or cents.
    pub amount_minor: Option<u64>,
}

impl Message {
    pub fn new(
        id: impl Into<String>,
        source: Source,
        author: impl Into<String>,
        text: impl Into<String>,
        kind: MessageKind,
        timestamp_secs: u64,
    ) -> Self {
        Self {
            id: id.into(),
            source,
            author: author.into(),
            text: text.into(),
            kind,
            timestamp_secs,
            amount_minor: None,
        }
    }

    pub fn priority(&self) -> Priority {
        self.kind.priority()
    }

    /// The line as it should be spoken and subtitled. Content first,
    /// classification after, nothing said twice.
    pub fn spoken_text(&self) -> String {
        self.line(true)
    }

    /// The line, naming where ordinary chat came from only if asked to. With
    /// one source, hearing its name every time is noise.
    pub fn line(&self, name_source: bool) -> String {
        match self.kind {
            MessageKind::System | MessageKind::Donation if self.author.is_empty() => {
                self.text.clone()
            }
            MessageKind::Donation => match self.amount_minor {
                Some(amount) => format!(
                    "{} donated {}.{}: {}",
                    self.author,
                    amount / 100,
                    format!("{:02}", amount % 100),
                    self.text
                ),
                None => format!("{} donated: {}", self.author, self.text),
            },
            MessageKind::Membership => format!("{} just became a member. {}", self.author, self.text)
                .trim_end()
                .to_string(),
            _ if name_source => {
                format!("{} on {}: {}", self.author, self.source.label(), self.text)
            }
            _ => format!("{}: {}", self.author, self.text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn donations_and_owner_jump_queue() {
        assert_eq!(MessageKind::Donation.priority(), Priority::Urgent);
        assert_eq!(MessageKind::Owner.priority(), Priority::High);
        assert_eq!(MessageKind::Moderator.priority(), Priority::High);
        assert!(MessageKind::Chat.priority() < MessageKind::Mention.priority());
        assert_eq!(MessageKind::System.priority(), Priority::Low);
    }

    #[test]
    fn spoken_text_names_author_and_source() {
        let m = Message::new("1", Source::Mastodon, "Chloe", "hello", MessageKind::Mention, 0);
        assert_eq!(m.spoken_text(), "Chloe on Mastodon: hello");
    }

    #[test]
    fn spoken_text_formats_donation_amount() {
        let mut m = Message::new("2", Source::YouTube, "George", "keep it up", MessageKind::Donation, 0);
        m.amount_minor = Some(1050);
        assert_eq!(m.spoken_text(), "George donated 10.50: keep it up");
    }
}
