//! Summary scheduling. Collects messages since the last summary, decides
//! when a summary is due by time or count, and tracks which messages the
//! streamer already acknowledged so a check-in only covers missed ones.
//!
//! The actual summarising is a provider trait in a later crate. This
//! module only decides when, and hands over the exact batch. Summaries
//! must quote people exactly or not at all: grouping that misquotes
//! people is a known LBot flaw to beat.

use std::collections::HashSet;

use crate::message::Message;

#[derive(Debug, Clone)]
pub struct SummaryScheduler {
    pending: Vec<Message>,
    seen_ids: HashSet<String>,
    acknowledged_ids: HashSet<String>,
    last_summary_at_secs: u64,
    /// Due when this many seconds pass with messages waiting. 0 disables.
    pub interval_secs: u64,
    /// Due when this many messages are waiting. 0 disables.
    pub count_threshold: usize,
}

impl Default for SummaryScheduler {
    fn default() -> Self {
        Self::new(300, 25)
    }
}

impl SummaryScheduler {
    pub fn new(interval_secs: u64, count_threshold: usize) -> Self {
        Self {
            pending: Vec::new(),
            seen_ids: HashSet::new(),
            acknowledged_ids: HashSet::new(),
            last_summary_at_secs: 0,
            interval_secs,
            count_threshold,
        }
    }

    /// Add a message. Returns false for duplicates and for messages the
    /// streamer already acknowledged.
    pub fn add(&mut self, message: Message) -> bool {
        if self.acknowledged_ids.contains(&message.id) {
            return false;
        }
        if !self.seen_ids.insert(message.id.clone()) {
            return false;
        }
        self.pending.push(message);
        true
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Mark messages as acknowledged, for example read aloud already or
    /// answered by the streamer. They leave the pending batch and never
    /// come back.
    pub fn acknowledge(&mut self, ids: &[&str]) {
        for id in ids {
            self.acknowledged_ids.insert((*id).to_string());
        }
        self.pending
            .retain(|m| !self.acknowledged_ids.contains(&m.id));
    }

    pub fn acknowledge_all_pending(&mut self) {
        for message in self.pending.drain(..) {
            self.acknowledged_ids.insert(message.id);
        }
    }

    /// Is a summary due at this time?
    pub fn due(&self, now_secs: u64) -> bool {
        if self.pending.is_empty() {
            return false;
        }
        if self.count_threshold > 0 && self.pending.len() >= self.count_threshold {
            return true;
        }
        if self.interval_secs > 0
            && now_secs.saturating_sub(self.last_summary_at_secs) >= self.interval_secs
        {
            return true;
        }
        false
    }

    /// Take the batch to summarise, whether or not it was due. This is
    /// the check-in button: only missed, unacknowledged messages.
    pub fn take_batch(&mut self, now_secs: u64) -> Vec<Message> {
        self.last_summary_at_secs = now_secs;
        std::mem::take(&mut self.pending)
    }

    /// Put a batch back after a failed summary call. The messages
    /// were taken with [`SummaryScheduler::take_batch`], so their ids
    /// are in the seen set; restoring clears that for exactly these
    /// ids, unless they were acknowledged in the meantime. A failed
    /// summary must never eat the messages it was meant to cover.
    pub fn restore_batch(&mut self, messages: Vec<Message>) {
        for message in messages {
            if self.acknowledged_ids.contains(&message.id) {
                continue;
            }
            self.seen_ids.remove(&message.id);
            self.add(message);
        }
    }

    /// Take the batch only if due.
    pub fn take_batch_if_due(&mut self, now_secs: u64) -> Option<Vec<Message>> {
        if self.due(now_secs) {
            Some(self.take_batch(now_secs))
        } else {
            None
        }
    }

    pub fn last_summary_at_secs(&self) -> u64 {
        self.last_summary_at_secs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{MessageKind, Source};

    fn msg(id: &str) -> Message {
        Message::new(id, Source::YouTube, "Viewer", "hi", MessageKind::Chat, 0)
    }

    #[test]
    fn due_by_count() {
        let mut s = SummaryScheduler::new(0, 3);
        s.add(msg("1"));
        s.add(msg("2"));
        assert!(!s.due(0));
        s.add(msg("3"));
        assert!(s.due(0));
        let batch = s.take_batch_if_due(0).unwrap();
        assert_eq!(batch.len(), 3);
        assert_eq!(s.pending_len(), 0);
        assert!(!s.due(0));
    }

    #[test]
    fn due_by_time() {
        let mut s = SummaryScheduler::new(300, 0);
        s.add(msg("1"));
        assert!(!s.due(100));
        assert!(s.due(300));
    }

    #[test]
    fn never_due_when_empty() {
        let s = SummaryScheduler::new(1, 1);
        assert!(!s.due(10_000));
    }

    #[test]
    fn duplicates_are_ignored() {
        let mut s = SummaryScheduler::new(0, 0);
        assert!(s.add(msg("1")));
        assert!(!s.add(msg("1")));
        assert_eq!(s.pending_len(), 1);
    }

    #[test]
    fn acknowledged_messages_leave_batch_and_stay_out() {
        let mut s = SummaryScheduler::new(0, 0);
        s.add(msg("1"));
        s.add(msg("2"));
        s.acknowledge(&["1"]);
        assert_eq!(s.pending_len(), 1);
        // A reconnect replay of the acknowledged message stays out.
        assert!(!s.add(msg("1")));
        let batch = s.take_batch(10);
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].id, "2");
    }

    #[test]
    fn restored_batch_comes_back_after_failed_summary() {
        let mut s = SummaryScheduler::new(0, 0);
        s.add(msg("1"));
        s.add(msg("2"));
        let batch = s.take_batch(10);
        assert_eq!(s.pending_len(), 0);
        s.restore_batch(batch);
        assert_eq!(s.pending_len(), 2);
        // Acknowledged while the call was failing: stays out.
        let batch = s.take_batch(20);
        s.acknowledge(&["1"]);
        s.restore_batch(batch);
        assert_eq!(s.pending_len(), 1);
        assert_eq!(s.take_batch(30)[0].id, "2");
    }

    #[test]
    fn check_in_resets_the_clock() {
        let mut s = SummaryScheduler::new(300, 0);
        s.add(msg("1"));
        let batch = s.take_batch(500);
        assert_eq!(batch.len(), 1);
        assert_eq!(s.last_summary_at_secs(), 500);
        s.add(msg("2"));
        assert!(!s.due(600));
        assert!(s.due(800));
    }
}
