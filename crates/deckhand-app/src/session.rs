//! One stream's chat, from arriving to being spoken: filters, the speech
//! queue, what was missed, and the log. No window and no sound, so it can be
//! tested.

use crate::settings::{ReadingMode, Settings};
use deckhand_core::{
    FilterOutcome, Filters, Message, SpeechQueue, SpokenLine, StandingRules, SummaryScheduler,
};
use std::collections::HashMap;

/// Messages kept as context for a question.
const RECENT: usize = 50;
/// This many missed messages are quicker read out than summarised.
const FEW: usize = 3;
/// Rows kept in the chat list.
const CHAT_ROWS: usize = 1000;

#[derive(Default)]
pub struct Session {
    filters: Filters,
    pub queue: SpeechQueue,
    /// What was missed: chat that won't be read aloud, waiting for a summary.
    pub missed: SummaryScheduler,
    pub rules: StandingRules,
    reading: ReadingMode,
    catch_up_secs: u64,
    /// The bot's name, for the log.
    name: String,
    /// Whether to say where each message is from, as there are several places.
    pub name_sources: bool,
    /// Queued messages, by id, in case they end up missed.
    waiting: HashMap<String, Message>,
    recent: Vec<Message>,
    /// The chat list's rows: message id and text, oldest first.
    pub chat: Vec<(String, String)>,
    /// Everything Deckhand said, oldest first.
    pub spoken: Vec<String>,
    /// The log file's lines.
    pub log: Vec<String>,
}

impl Session {
    pub fn new(settings: &Settings, now: u64) -> Self {
        let mut session = Self::default();
        session.configure(settings);
        // So the first message doesn't count as five minutes' worth.
        session.missed.take_batch(now);
        session
    }

    /// Takes up changed settings, mid-stream or not.
    pub fn configure(&mut self, settings: &Settings) {
        self.filters = Filters {
            blocked_words: settings.blocked_words.clone(),
            blocked_users: settings.blocked_users.clone(),
            strip_urls: settings.strip_urls,
            max_length: settings.max_spoken_length,
        };
        self.rules.clear();
        for rule in &settings.rules {
            self.rules.add(rule.clone());
        }
        self.reading = settings.reading_mode;
        self.name = settings.name.clone();
        self.catch_up_secs = settings.catch_up_secs;
        self.missed.interval_secs = settings.summary_interval_secs;
        self.missed.count_threshold = settings.summary_count;
        self.queue.set_max_len(settings.queue_length);
        self.collect_dropped();
    }

    pub fn recent(&self) -> &[Message] {
        &self.recent
    }

    /// Takes in a message from any source.
    pub fn ingest(&mut self, message: Message, now: u64) {
        let line = message.line(self.name_sources);
        let cleaned = match self.filters.apply(&message) {
            FilterOutcome::BlockedUser | FilterOutcome::BlockedWord(_) => {
                self.log(&format!("Blocked: {line}"));
                return;
            }
            FilterOutcome::Empty => None,
            FilterOutcome::Passed(cleaned) => Some(cleaned),
        };
        self.log(&line);
        self.chat.push((message.id, line));
        if self.chat.len() > CHAT_ROWS {
            self.chat.remove(0);
        }
        let Some(cleaned) = cleaned else { return };
        self.recent.push(cleaned.clone());
        if self.recent.len() > RECENT {
            self.recent.remove(0);
        }
        if self.reading == ReadingMode::SummariesOnly {
            self.missed.add(cleaned);
        } else {
            self.waiting.insert(cleaned.id.clone(), cleaned.clone());
            let mut line = SpokenLine::from_message(&cleaned, now);
            line.text = cleaned.line(self.name_sources);
            self.queue.enqueue(line);
            self.collect_dropped();
        }
    }

    /// Takes back a message a moderator deleted. Returns whether it was shown.
    pub fn delete(&mut self, id: &str) -> bool {
        self.queue.remove_message(id);
        self.waiting.remove(id);
        self.missed.acknowledge(&[id]);
        self.recent.retain(|message| message.id != id);
        let before = self.chat.len();
        self.chat.retain(|(row, _)| row != id);
        self.chat.len() < before
    }

    /// The next line to speak, once chat that has gone stale is skipped.
    pub fn next_line(&mut self, now: u64) -> Option<SpokenLine> {
        if self.catch_up_secs > 0 {
            self.queue.catch_up_and_announce(now, self.catch_up_secs);
            self.collect_dropped();
        }
        let line = self.queue.next_line()?;
        if let Some(id) = &line.message_id {
            self.waiting.remove(id);
        }
        self.spoken.push(line.text.clone());
        self.log(&format!("{} said: {}", self.name, line.text));
        Some(line)
    }

    /// Stops the current line and empties the queue. Chat that was still
    /// waiting counts as missed. Returns how many lines were waiting.
    pub fn stop_talking(&mut self) -> usize {
        self.queue.interrupt_current();
        let cleared = self.queue.clear();
        let mut unread: Vec<Message> = self.waiting.drain().map(|(_, message)| message).collect();
        unread.sort_by_key(|message| message.timestamp_secs);
        for message in unread {
            self.missed.add(message);
        }
        cleared
    }

    /// If only a few messages were missed, takes them and gives them word for
    /// word, which is better than a summary and needs no AI.
    pub fn read_out_few(&mut self, now: u64) -> Option<String> {
        if !(1..=FEW).contains(&self.missed.pending_len()) {
            return None;
        }
        let missed = self.missed.take_batch(now);
        let lines: Vec<String> =
            missed.iter().map(|message| message.line(self.name_sources)).collect();
        let count = match lines.len() {
            1 => "one message".to_string(),
            count => format!("{count} messages"),
        };
        Some(format!("You missed {count}. {}", lines.join(". ")))
    }

    /// Whether to summarise without being asked.
    pub fn summary_due(&self, now: u64) -> bool {
        self.reading != ReadingMode::EveryMessage && self.missed.due(now)
    }

    /// Chat the queue gave up on becomes chat for the next summary.
    fn collect_dropped(&mut self) {
        for line in self.queue.drain_dropped() {
            if let Some(message) = line.message_id.and_then(|id| self.waiting.remove(&id)) {
                self.missed.add(message);
            }
        }
    }

    pub fn log(&mut self, line: &str) {
        self.log.push(format!("{} {line}", crate::clock::time()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deckhand_core::{MessageKind, Source};

    fn chat(id: &str, text: &str, now: u64) -> Message {
        Message::new(id, Source::YouTube, "Viewer", text, MessageKind::Chat, now)
    }

    fn session(change: impl FnOnce(&mut Settings)) -> Session {
        let mut settings = Settings::default();
        change(&mut settings);
        Session::new(&settings, 1000)
    }

    #[test]
    fn a_message_is_shown_spoken_and_not_missed() {
        let mut session = session(|settings| settings.name = "Sample".into());
        session.ingest(chat("1", "hello", 1000), 1000);
        assert_eq!(session.chat[0].1, "Viewer: hello");
        assert_eq!(session.next_line(1000).unwrap().text, "Viewer: hello");
        assert_eq!(session.spoken.len(), 1);
        assert!(session.log[1].ends_with("Sample said: Viewer: hello"));
        assert_eq!(session.missed.pending_len(), 0);
        assert!(session.next_line(1000).is_none());
    }

    #[test]
    fn the_source_is_named_when_there_are_several() {
        let mut session = session(|_| {});
        session.name_sources = true;
        session.ingest(chat("1", "hello", 1000), 1000);
        assert_eq!(session.chat[0].1, "Viewer on YouTube: hello");
        assert_eq!(session.next_line(1000).unwrap().text, "Viewer on YouTube: hello");
    }

    #[test]
    fn a_link_is_shown_but_not_spoken() {
        let mut session = session(|_| {});
        session.ingest(chat("1", "https://example.com", 1000), 1000);
        assert!(session.chat[0].1.contains("https://example.com"));
        assert!(session.next_line(1000).is_none());
    }

    #[test]
    fn blocked_chat_is_only_in_the_log() {
        let mut session = session(|settings| settings.blocked_words.push("rude".into()));
        session.ingest(chat("1", "something Rude", 1000), 1000);
        assert!(session.chat.is_empty());
        assert!(session.next_line(1000).is_none());
        assert!(session.log[0].contains("Blocked"));
    }

    #[test]
    fn chat_that_does_not_fit_is_missed_not_lost() {
        let mut session = session(|settings| settings.queue_length = 2);
        for id in ["1", "2", "3"] {
            session.ingest(chat(id, id, 1000), 1000);
        }
        let missed = session.missed.take_batch(1000);
        assert_eq!(missed.len(), 1);
        assert_eq!(missed[0].id, "3");
    }

    #[test]
    fn stale_chat_is_skipped_out_loud_and_missed() {
        let mut session = session(|settings| settings.catch_up_secs = 60);
        session.ingest(chat("1", "old", 1000), 1000);
        assert_eq!(
            session.next_line(1100).unwrap().text,
            "Skipped 1 message to catch up to live."
        );
        assert_eq!(session.missed.pending_len(), 1);
    }

    #[test]
    fn a_few_missed_messages_are_read_out_and_more_are_not() {
        let mut session = session(|settings| settings.reading_mode = ReadingMode::SummariesOnly);
        assert_eq!(session.read_out_few(1000), None);
        session.ingest(chat("1", "pew pew", 1000), 1000);
        let said = session.read_out_few(1000);
        assert_eq!(said.as_deref(), Some("You missed one message. Viewer: pew pew"));
        assert_eq!(session.missed.pending_len(), 0);
        for id in ["2", "3", "4", "5"] {
            session.ingest(chat(id, id, 1000), 1000);
        }
        assert_eq!(session.read_out_few(1000), None);
        assert_eq!(session.missed.pending_len(), 4, "they're left for the summary");
    }

    #[test]
    fn stopping_keeps_unread_chat_as_missed_in_order() {
        let mut session = session(|_| {});
        for (id, now) in [("1", 1000), ("2", 1001), ("3", 1002)] {
            session.ingest(chat(id, id, now), now);
        }
        session.next_line(1002);
        assert_eq!(session.stop_talking(), 2);
        let ids: Vec<String> =
            session.missed.take_batch(1002).into_iter().map(|message| message.id).collect();
        assert_eq!(ids, ["2", "3"]);
    }

    #[test]
    fn a_deleted_message_is_gone_everywhere() {
        let mut session = session(|settings| settings.queue_length = 1);
        session.ingest(chat("queued", "a", 1000), 1000);
        session.ingest(chat("missed", "b", 1000), 1000);
        assert!(session.delete("queued"));
        assert!(session.delete("missed"));
        assert!(session.next_line(1000).is_none());
        assert_eq!(session.stop_talking(), 0);
        assert_eq!(session.missed.pending_len(), 0);
        assert!(session.chat.is_empty() && session.recent().is_empty());
    }

    #[test]
    fn summaries_only_reads_no_chat_and_every_message_sends_no_summary() {
        let mut quiet = session(|settings| {
            settings.reading_mode = ReadingMode::SummariesOnly;
            settings.summary_count = 2;
        });
        quiet.ingest(chat("1", "a", 1000), 1000);
        assert!(!quiet.summary_due(1000), "one message isn't due yet");
        quiet.ingest(chat("2", "b", 1000), 1000);
        assert!(quiet.next_line(1000).is_none());
        assert!(quiet.summary_due(1000));

        let mut reading = session(|settings| {
            settings.reading_mode = ReadingMode::EveryMessage;
            settings.queue_length = 1;
            settings.summary_count = 1;
        });
        reading.ingest(chat("1", "a", 1000), 1000);
        reading.ingest(chat("2", "b", 1000), 1000);
        assert_eq!(reading.missed.pending_len(), 1);
        assert!(!reading.summary_due(1000));
    }
}
