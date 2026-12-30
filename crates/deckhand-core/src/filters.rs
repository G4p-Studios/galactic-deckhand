//! Message filters, applied before a message reaches the queue or the
//! summariser. Blocked words and users, URL stripping, length cap.

use crate::message::Message;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilterOutcome {
    /// Message passed, possibly cleaned.
    Passed(Message),
    BlockedUser,
    BlockedWord(String),
    /// Nothing left after cleaning, for example a message that was only
    /// a URL with URL stripping on.
    Empty,
}

#[derive(Debug, Clone)]
pub struct Filters {
    pub blocked_words: Vec<String>,
    pub blocked_users: Vec<String>,
    pub strip_urls: bool,
    /// Maximum spoken length in characters. 0 means no cap.
    pub max_length: usize,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            blocked_words: Vec::new(),
            blocked_users: Vec::new(),
            strip_urls: true,
            max_length: 280,
        }
    }
}

impl Filters {
    pub fn apply(&self, message: &Message) -> FilterOutcome {
        let author_lower = message.author.to_lowercase();
        if self
            .blocked_users
            .iter()
            .any(|u| u.to_lowercase() == author_lower)
        {
            return FilterOutcome::BlockedUser;
        }

        let mut text = message.text.clone();
        if self.strip_urls {
            text = strip_urls(&text);
        }

        let text_lower = text.to_lowercase();
        for word in &self.blocked_words {
            if !word.is_empty() && text_lower.contains(&word.to_lowercase()) {
                return FilterOutcome::BlockedWord(word.clone());
            }
        }

        text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return FilterOutcome::Empty;
        }

        if self.max_length > 0 && text.chars().count() > self.max_length {
            text = text.chars().take(self.max_length).collect::<String>();
            text = text.trim_end().to_string();
            text.push_str("...");
        }

        let mut cleaned = message.clone();
        cleaned.text = text;
        FilterOutcome::Passed(cleaned)
    }
}

/// Remove http, https and www links. Deliberately simple: a link read
/// aloud helps nobody, and the full text stays in the log.
pub fn strip_urls(text: &str) -> String {
    text.split_whitespace()
        .filter(|word| {
            let lower = word.to_lowercase();
            !(lower.starts_with("http://")
                || lower.starts_with("https://")
                || lower.starts_with("www."))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{MessageKind, Source};

    fn msg(author: &str, text: &str) -> Message {
        Message::new("1", Source::YouTube, author, text, MessageKind::Chat, 0)
    }

    #[test]
    fn blocked_user_is_case_insensitive() {
        let f = Filters {
            blocked_users: vec!["SpamBot".into()],
            ..Default::default()
        };
        assert_eq!(f.apply(&msg("spambot", "hi")), FilterOutcome::BlockedUser);
    }

    #[test]
    fn blocked_word_is_case_insensitive() {
        let f = Filters {
            blocked_words: vec!["free followers".into()],
            ..Default::default()
        };
        assert_eq!(
            f.apply(&msg("Viewer", "get FREE FOLLOWERS here")),
            FilterOutcome::BlockedWord("free followers".into())
        );
    }

    #[test]
    fn urls_are_stripped() {
        let f = Filters::default();
        match f.apply(&msg("Viewer", "look at https://example.com/page please")) {
            FilterOutcome::Passed(m) => assert_eq!(m.text, "look at please"),
            other => panic!("expected pass, got {other:?}"),
        }
    }

    #[test]
    fn url_only_message_becomes_empty() {
        let f = Filters::default();
        assert_eq!(
            f.apply(&msg("Viewer", "https://example.com")),
            FilterOutcome::Empty
        );
    }

    #[test]
    fn urls_kept_when_stripping_off() {
        let f = Filters {
            strip_urls: false,
            ..Default::default()
        };
        match f.apply(&msg("Viewer", "see https://example.com")) {
            FilterOutcome::Passed(m) => assert!(m.text.contains("https://example.com")),
            other => panic!("expected pass, got {other:?}"),
        }
    }

    #[test]
    fn long_text_is_truncated_with_ellipsis() {
        let f = Filters {
            max_length: 10,
            ..Default::default()
        };
        match f.apply(&msg("Viewer", "this is a very long message indeed")) {
            FilterOutcome::Passed(m) => {
                assert_eq!(m.text, "this is a...");
            }
            other => panic!("expected pass, got {other:?}"),
        }
    }

    #[test]
    fn zero_max_length_means_no_cap() {
        let f = Filters {
            max_length: 0,
            ..Default::default()
        };
        let long = "word ".repeat(200);
        match f.apply(&msg("Viewer", long.trim())) {
            FilterOutcome::Passed(m) => assert!(m.text.chars().count() > 280),
            other => panic!("expected pass, got {other:?}"),
        }
    }
}
