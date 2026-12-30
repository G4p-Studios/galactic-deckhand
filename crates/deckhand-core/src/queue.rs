//! The speech queue. This is the heart of Galactic Deckhand and the
//! reason LiveChatter felt buggy: busy chat must never pile up into an
//! endless backlog or talk over itself.
//!
//! Rules:
//! - Donations, owner, moderator, membership, mentions and replies jump
//!   ahead of ordinary chat.
//! - The queue has a maximum length. When full, ordinary chat is dropped
//!   into a buffer the summariser can drain, so it is summarised rather
//!   than read late. A high priority line evicts the oldest lowest
//!   priority line instead of being dropped itself.
//! - Catch-up mode skips stale ordinary chat, keeps the important lines,
//!   and reports how many were skipped so the bot can say so.
//! - Every spoken line is an event with text, source and priority, so
//!   the subtitles overlay is just another consumer of the same queue.
//! - Interrupt support: stop the current line, optionally replacing it.

use std::collections::HashSet;

use crate::message::{Message, MessageKind, Priority, Source};

/// One line to speak, and to show as subtitles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpokenLine {
    pub text: String,
    pub source: Source,
    pub kind: MessageKind,
    pub priority: Priority,
    pub author: String,
    pub message_id: Option<String>,
    pub enqueued_at_secs: u64,
}

impl SpokenLine {
    pub fn from_message(message: &Message, now_secs: u64) -> Self {
        Self {
            text: message.spoken_text(),
            source: message.source,
            kind: message.kind,
            priority: message.priority(),
            author: message.author.clone(),
            message_id: Some(message.id.clone()),
            enqueued_at_secs: now_secs,
        }
    }

    /// A line the bot says itself: summary, answer, announcement.
    pub fn bot(text: impl Into<String>, priority: Priority, now_secs: u64) -> Self {
        Self {
            text: text.into(),
            source: Source::Bot,
            kind: MessageKind::System,
            priority,
            author: String::new(),
            message_id: None,
            enqueued_at_secs: now_secs,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Accepted,
    /// Same message id seen before, across a reconnect for example.
    Duplicate,
    /// Queue full of equal or higher priority lines. The message went to
    /// the dropped buffer for summarising instead of being read late.
    DroppedForSummary,
    /// Queue was full, so the oldest lowest priority line was evicted to
    /// the dropped buffer to make room for this one.
    AcceptedByEvicting,
}

#[derive(Debug, Clone)]
pub struct SpeechQueue {
    lines: Vec<SpokenLine>,
    current: Option<SpokenLine>,
    max_len: usize,
    seen_ids: HashSet<String>,
    dropped: Vec<SpokenLine>,
    total_skipped: u64,
}

impl Default for SpeechQueue {
    fn default() -> Self {
        Self::new(20)
    }
}

impl SpeechQueue {
    pub fn new(max_len: usize) -> Self {
        Self {
            lines: Vec::new(),
            current: None,
            max_len: max_len.max(1),
            seen_ids: HashSet::new(),
            dropped: Vec::new(),
            total_skipped: 0,
        }
    }

    pub fn max_len(&self) -> usize {
        self.max_len
    }

    pub fn set_max_len(&mut self, max_len: usize) {
        self.max_len = max_len.max(1);
        while self.lines.len() > self.max_len {
            if let Some(evicted) = self.evict_lowest_oldest() {
                self.dropped.push(evicted);
            } else {
                break;
            }
        }
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn current(&self) -> Option<&SpokenLine> {
        self.current.as_ref()
    }

    pub fn total_skipped(&self) -> u64 {
        self.total_skipped
    }

    pub fn enqueue_message(&mut self, message: &Message, now_secs: u64) -> EnqueueOutcome {
        self.enqueue(SpokenLine::from_message(message, now_secs))
    }

    pub fn enqueue(&mut self, line: SpokenLine) -> EnqueueOutcome {
        if let Some(id) = &line.message_id {
            if !self.seen_ids.insert(id.clone()) {
                return EnqueueOutcome::Duplicate;
            }
        }
        if self.lines.len() < self.max_len {
            self.lines.push(line);
            return EnqueueOutcome::Accepted;
        }
        // Full. A more important line evicts the oldest least important.
        let lowest = self.lines.iter().map(|l| l.priority).min();
        if let Some(lowest) = lowest {
            if line.priority > lowest {
                if let Some(evicted) = self.evict_lowest_oldest() {
                    self.dropped.push(evicted);
                    self.lines.push(line);
                    return EnqueueOutcome::AcceptedByEvicting;
                }
            }
        }
        self.dropped.push(line);
        EnqueueOutcome::DroppedForSummary
    }

    fn evict_lowest_oldest(&mut self) -> Option<SpokenLine> {
        let lowest = self.lines.iter().map(|l| l.priority).min()?;
        let index = self.lines.iter().position(|l| l.priority == lowest)?;
        Some(self.lines.remove(index))
    }

    /// Take the next line to speak: highest priority first, oldest first
    /// within a priority. Sets it as the current line, which is what the
    /// subtitles overlay shows.
    pub fn next_line(&mut self) -> Option<SpokenLine> {
        if self.lines.is_empty() {
            self.current = None;
            return None;
        }
        let best_priority = self.lines.iter().map(|l| l.priority).max().unwrap();
        let index = self
            .lines
            .iter()
            .position(|l| l.priority == best_priority)
            .unwrap();
        let line = self.lines.remove(index);
        self.current = Some(line.clone());
        Some(line)
    }

    /// The current line finished speaking.
    pub fn finish_current(&mut self) {
        self.current = None;
    }

    /// Stop the current line now. Returns it so the caller can log it.
    /// Character lines interrupt rather than queue: a buffer of five
    /// would never stop talking.
    pub fn interrupt_current(&mut self) -> Option<SpokenLine> {
        self.current.take()
    }

    /// Interrupt whatever is speaking and speak this line next, ahead of
    /// everything queued. Used for stop commands and urgent answers.
    pub fn interrupt_with(&mut self, line: SpokenLine) -> Option<SpokenLine> {
        let interrupted = self.interrupt_current();
        // Front of the queue regardless of priority, by marking Urgent
        // and placing it first among Urgent lines via enqueue order is
        // not enough, so insert directly.
        let mut line = line;
        line.priority = Priority::Urgent;
        if let Some(id) = &line.message_id {
            self.seen_ids.insert(id.clone());
        }
        self.lines.insert(0, line);
        interrupted
    }

    /// Catch up to live: drop ordinary lines older than max_age_secs,
    /// keep High and Urgent lines however old, and return how many were
    /// skipped. Skipped lines go to the dropped buffer for summarising.
    pub fn catch_up(&mut self, now_secs: u64, max_age_secs: u64) -> usize {
        let mut skipped = 0;
        let mut kept = Vec::with_capacity(self.lines.len());
        for line in self.lines.drain(..) {
            let age = now_secs.saturating_sub(line.enqueued_at_secs);
            if age > max_age_secs && line.priority <= Priority::Normal {
                skipped += 1;
                self.dropped.push(line);
            } else {
                kept.push(line);
            }
        }
        self.lines = kept;
        self.total_skipped += skipped as u64;
        skipped
    }

    /// Catch up and, if anything was skipped, enqueue the announcement
    /// so the bot says so out loud and in subtitles. Returns the count.
    pub fn catch_up_and_announce(&mut self, now_secs: u64, max_age_secs: u64) -> usize {
        let skipped = self.catch_up(now_secs, max_age_secs);
        if skipped > 0 {
            let noun = if skipped == 1 { "message" } else { "messages" };
            self.enqueue(SpokenLine::bot(
                format!("Skipped {skipped} {noun} to catch up to live."),
                Priority::High,
                now_secs,
            ));
        }
        skipped
    }

    /// Lines dropped because speech fell behind. The summariser drains
    /// these so busy chat becomes a summary instead of a backlog.
    pub fn drain_dropped(&mut self) -> Vec<SpokenLine> {
        std::mem::take(&mut self.dropped)
    }

    pub fn dropped_len(&self) -> usize {
        self.dropped.len()
    }

    /// Forget a message a moderator deleted, so it is never read out.
    /// Its id stays seen. Returns whether it was waiting to be spoken.
    pub fn remove_message(&mut self, message_id: &str) -> bool {
        let is_it = |line: &SpokenLine| line.message_id.as_deref() == Some(message_id);
        let before = self.lines.len();
        self.lines.retain(|line| !is_it(line));
        self.dropped.retain(|line| !is_it(line));
        self.lines.len() < before
    }

    /// Clear everything queued. Seen ids are kept, so a reconnect replay
    /// does not re-read chat. Returns how many lines were cleared.
    pub fn clear(&mut self) -> usize {
        let count = self.lines.len();
        self.lines.clear();
        self.current = None;
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(id: &str, text: &str, at: u64) -> Message {
        Message::new(id, Source::YouTube, "Viewer", text, MessageKind::Chat, at)
    }

    #[test]
    fn donation_jumps_ahead_of_chat() {
        let mut q = SpeechQueue::new(20);
        q.enqueue_message(&chat("1", "first", 0), 0);
        q.enqueue_message(&chat("2", "second", 0), 0);
        let donation = Message::new("3", Source::YouTube, "George", "thanks", MessageKind::Donation, 0);
        q.enqueue_message(&donation, 0);
        assert_eq!(q.next_line().unwrap().author, "George");
        assert!(q.next_line().unwrap().text.contains("first"));
    }

    #[test]
    fn fifo_within_same_priority() {
        let mut q = SpeechQueue::new(20);
        q.enqueue_message(&chat("1", "one", 0), 0);
        q.enqueue_message(&chat("2", "two", 0), 0);
        assert!(q.next_line().unwrap().text.contains("one"));
        assert!(q.next_line().unwrap().text.contains("two"));
        assert!(q.next_line().is_none());
    }

    #[test]
    fn duplicates_are_rejected() {
        let mut q = SpeechQueue::new(20);
        assert_eq!(q.enqueue_message(&chat("1", "hi", 0), 0), EnqueueOutcome::Accepted);
        assert_eq!(q.enqueue_message(&chat("1", "hi", 0), 1), EnqueueOutcome::Duplicate);
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn full_queue_drops_ordinary_chat_for_summary() {
        let mut q = SpeechQueue::new(2);
        q.enqueue_message(&chat("1", "one", 0), 0);
        q.enqueue_message(&chat("2", "two", 0), 0);
        assert_eq!(
            q.enqueue_message(&chat("3", "three", 0), 0),
            EnqueueOutcome::DroppedForSummary
        );
        assert_eq!(q.len(), 2);
        let dropped = q.drain_dropped();
        assert_eq!(dropped.len(), 1);
        assert!(dropped[0].text.contains("three"));
        assert_eq!(q.dropped_len(), 0);
    }

    #[test]
    fn donation_evicts_oldest_chat_when_full() {
        let mut q = SpeechQueue::new(2);
        q.enqueue_message(&chat("1", "one", 0), 0);
        q.enqueue_message(&chat("2", "two", 0), 0);
        let donation = Message::new("3", Source::YouTube, "George", "thanks", MessageKind::Donation, 0);
        assert_eq!(
            q.enqueue_message(&donation, 0),
            EnqueueOutcome::AcceptedByEvicting
        );
        assert_eq!(q.len(), 2);
        assert_eq!(q.next_line().unwrap().author, "George");
        let dropped = q.drain_dropped();
        assert!(dropped[0].text.contains("one"));
    }

    #[test]
    fn catch_up_skips_stale_chat_keeps_important() {
        let mut q = SpeechQueue::new(20);
        q.enqueue_message(&chat("1", "old one", 0), 0);
        q.enqueue_message(&chat("2", "old two", 0), 0);
        let mention = Message::new("3", Source::Mastodon, "Chloe", "old mention", MessageKind::Mention, 0);
        q.enqueue_message(&mention, 0);
        q.enqueue_message(&chat("4", "fresh", 100), 100);
        let skipped = q.catch_up(100, 30);
        assert_eq!(skipped, 2);
        assert_eq!(q.len(), 2);
        assert_eq!(q.total_skipped(), 2);
        assert_eq!(q.drain_dropped().len(), 2);
    }

    #[test]
    fn catch_up_announces_skipped_count() {
        let mut q = SpeechQueue::new(20);
        q.enqueue_message(&chat("1", "old", 0), 0);
        let skipped = q.catch_up_and_announce(100, 30);
        assert_eq!(skipped, 1);
        let line = q.next_line().unwrap();
        assert_eq!(line.text, "Skipped 1 message to catch up to live.");
        assert_eq!(line.source, Source::Bot);
    }

    #[test]
    fn interrupt_stops_current_and_speaks_next() {
        let mut q = SpeechQueue::new(20);
        q.enqueue_message(&chat("1", "long rambling chat", 0), 0);
        q.enqueue_message(&chat("2", "queued", 0), 0);
        let speaking = q.next_line().unwrap();
        assert!(speaking.text.contains("long"));
        let interrupted = q.interrupt_with(SpokenLine::bot("Stop. Summary time.", Priority::Normal, 1));
        assert!(interrupted.unwrap().text.contains("long"));
        assert_eq!(q.next_line().unwrap().text, "Stop. Summary time.");
        assert!(q.current().is_some());
        q.finish_current();
        assert!(q.current().is_none());
    }

    #[test]
    fn shrinking_max_len_evicts_to_dropped() {
        let mut q = SpeechQueue::new(5);
        for i in 0..5 {
            q.enqueue_message(&chat(&i.to_string(), "hi", 0), 0);
        }
        q.set_max_len(2);
        assert_eq!(q.len(), 2);
        assert_eq!(q.dropped_len(), 3);
    }

    #[test]
    fn clear_keeps_dedupe_memory() {
        let mut q = SpeechQueue::new(20);
        q.enqueue_message(&chat("1", "hi", 0), 0);
        assert_eq!(q.clear(), 1);
        assert_eq!(q.enqueue_message(&chat("1", "hi", 0), 1), EnqueueOutcome::Duplicate);
    }

    #[test]
    fn deleted_message_is_never_spoken_or_summarised() {
        let message = |id: &str| {
            Message::new(id, Source::YouTube, "Viewer", id, MessageKind::Chat, 0)
        };
        let mut queue = SpeechQueue::new(2);
        for id in ["one", "two", "three"] {
            queue.enqueue_message(&message(id), 0);
        }
        assert!(queue.remove_message("one"));
        assert!(!queue.remove_message("three"), "dropped, so not waiting");
        assert_eq!(queue.next_line().unwrap().message_id.as_deref(), Some("two"));
        assert!(queue.next_line().is_none());
        assert!(queue.drain_dropped().is_empty());
        assert_eq!(queue.enqueue_message(&message("one"), 0), EnqueueOutcome::Duplicate);
    }
}
