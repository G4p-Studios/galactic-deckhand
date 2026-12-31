//! Galactic Deckhand core.
//!
//! Free and open source command ship for live broadcasting, and the
//! replacement for LiveChatter. Unified chat from YouTube, Mastodon and
//! AudioPub first, Discord, TeamTalk and Telegram later via Galactic
//! API. One speech queue, subtitles as another consumer of that queue,
//! snarky bot personality kept in.
//!
//! This crate is core only: no UI, no network, no external dependencies.
//! Everything here is deterministic and unit tested. Timestamps are
//! seconds since the Unix epoch, supplied by the caller.
//!
//! Accessibility rule for the whole project: a feature only counts as
//! done when it is fully keyboard operable and reads correctly in a
//! screen reader, verified in NVDA, not assumed from the code.

pub mod filters;
pub mod message;
pub mod queue;
pub mod rules;
pub mod summary;
pub mod usage;

pub use filters::{FilterOutcome, Filters};
pub use message::{Message, MessageKind, Priority, Source};
pub use queue::{EnqueueOutcome, SpeechQueue, SpokenLine};
pub use rules::StandingRules;
pub use summary::SummaryScheduler;
pub use usage::{PurposeUsage, UsageTracker};

/// How much snark the bot is allowed. Liam toned LBot down and his
/// viewers mourned the jerk era. Deckhand keeps it in: default Full.
/// Other streamers can turn it down if they want. Cowards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SnarkLevel {
    Off,
    Mild,
    #[default]
    Full,
}

/// Who the bot is: the name the streamer gave it, and how it carries on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Persona {
    pub name: String,
    pub snark: SnarkLevel,
}

impl Persona {
    pub const DEFAULT_NAME: &'static str = "Deckhand";
}

impl Default for Persona {
    fn default() -> Self {
        Self {
            name: Self::DEFAULT_NAME.to_string(),
            snark: SnarkLevel::default(),
        }
    }
}

impl SnarkLevel {
    pub fn label(self) -> &'static str {
        match self {
            SnarkLevel::Off => "Off",
            SnarkLevel::Mild => "Mild",
            SnarkLevel::Full => "Full",
        }
    }

    /// Personality instruction for summary and answer prompts.
    pub fn prompt_instruction(self) -> &'static str {
        match self {
            SnarkLevel::Off => "Be helpful and neutral. No jokes at anyone's expense.",
            SnarkLevel::Mild => {
                "Be helpful with light humour. Gentle teasing only, never mean."
            }
            SnarkLevel::Full => {
                "Be helpful and snarky. Funny insults and dry wit are welcome, \
                 punch at the situation, keep it good natured, and never be \
                 genuinely cruel. You are allowed to note that nobody muzzled you."
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snark_defaults_to_full() {
        assert_eq!(SnarkLevel::default(), SnarkLevel::Full);
        assert!(SnarkLevel::Full.prompt_instruction().contains("snarky"));
    }

    #[test]
    fn end_to_end_message_flow() {
        // Filter, queue, speak, subtitle: the whole core in one test.
        let filters = Filters::default();
        let mut queue = SpeechQueue::default();
        let mut scheduler = SummaryScheduler::default();

        let raw = Message::new(
            "yt-1",
            Source::YouTube,
            "George Wu",
            "check https://example.com this out",
            MessageKind::Chat,
            100,
        );
        let cleaned = match filters.apply(&raw) {
            FilterOutcome::Passed(m) => m,
            other => panic!("expected pass, got {other:?}"),
        };
        assert_eq!(queue.enqueue_message(&cleaned, 100), EnqueueOutcome::Accepted);
        assert!(scheduler.add(cleaned));

        let line = queue.next_line().unwrap();
        assert_eq!(line.text, "George Wu on YouTube: check this out");
        assert_eq!(line.source, Source::YouTube);
        // The subtitles overlay shows exactly the current line.
        assert_eq!(queue.current().unwrap().text, line.text);
    }
}
