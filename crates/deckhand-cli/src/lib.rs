//! Console demo pipeline for Galactic Deckhand.
//!
//! This is the end to end proof before the WxDragon window exists:
//! YouTube chat in, filters, speech queue, spoken lines printed in
//! words, subtitles overlay updated, the sound that would play named
//! rather than played, and a check-in summary on demand when a
//! provider is configured.
//!
//! Nothing here plays audio. Naming the sound is deliberate: Alex
//! judges audio by ear, and the real playback and device choice
//! belong to the app crate where he can test them with NVDA.
//!
//! The pipeline is a struct with an output callback, so tests can run
//! the whole flow offline with synthetic messages and the fake
//! provider. The binary in `main.rs` is argument parsing, threads and
//! printing; the decisions live here.

use deckhand_core::{
    EnqueueOutcome, FilterOutcome, Filters, Message, MessageKind, Persona, Priority,
    Source, SpeechQueue, SpokenLine, StandingRules, SummaryScheduler, UsageTracker,
};
use deckhand_providers::{
    record_completion, record_tts, BrainProvider, Purpose, TtsProvider,
};
use deckhand_sounds::{SoundEvent, SoundPack};

/// Everything the demo needs to run one stream session.
pub struct Pipeline {
    pub filters: Filters,
    pub queue: SpeechQueue,
    pub scheduler: SummaryScheduler,
    pub rules: StandingRules,
    pub usage: UsageTracker,
    pub persona: Persona,
    pub sound_pack: SoundPack,
    /// Recent messages kept for answer context, oldest first.
    recent: Vec<Message>,
    recent_cap: usize,
}

impl Default for Pipeline {
    fn default() -> Self {
        Self::new(SoundPack::default_pack())
    }
}

impl Pipeline {
    pub fn new(sound_pack: SoundPack) -> Self {
        Self {
            filters: Filters::default(),
            queue: SpeechQueue::default(),
            scheduler: SummaryScheduler::default(),
            rules: StandingRules::new(),
            usage: UsageTracker::new(),
            // Default Full. Liam toned his down; we do not.
            persona: Persona::default(),
            sound_pack,
            recent: Vec::new(),
            recent_cap: 50,
        }
    }

    pub fn recent(&self) -> &[Message] {
        &self.recent
    }

    /// Feed one message from any source. Returns announcement lines
    /// for the console, for example a filtered message or a queue
    /// drop. Accepted chat is announced when it is spoken, by
    /// [`Pipeline::speak_next`], not here, so priority order is what
    /// the console shows.
    pub fn ingest(&mut self, message: Message, now_secs: u64) -> Vec<String> {
        let cleaned = match self.filters.apply(&message) {
            FilterOutcome::Passed(cleaned) => cleaned,
            FilterOutcome::BlockedWord(word) => {
                return vec![format!(
                    "Filtered message from {} on {}: blocked word {word}.",
                    message.author,
                    message.source.label()
                )];
            }
            FilterOutcome::BlockedUser => {
                return vec![format!(
                    "Filtered message from {} on {}: blocked user.",
                    message.author,
                    message.source.label()
                )];
            }
            FilterOutcome::Empty => {
                return vec![format!(
                    "Filtered empty message from {} on {}.",
                    message.author,
                    message.source.label()
                )];
            }
        };
        self.recent.push(cleaned.clone());
        while self.recent.len() > self.recent_cap {
            self.recent.remove(0);
        }
        // Every accepted message is summary material until the
        // streamer acknowledges it. Speaking a line acknowledges it
        // in speak_next, so check-ins only cover what was missed.
        self.scheduler.add(cleaned.clone());
        match self.queue.enqueue_message(&cleaned, now_secs) {
            EnqueueOutcome::Accepted | EnqueueOutcome::AcceptedByEvicting => Vec::new(),
            EnqueueOutcome::Duplicate => vec![format!(
                "Duplicate message from {} ignored.",
                cleaned.author
            )],
            EnqueueOutcome::DroppedForSummary => vec![format!(
                "Speech queue full. Message from {} held for summary instead of read late.",
                cleaned.author
            )],
        }
    }

    /// Speak the next queued line: print it in words, name the sound,
    /// and hand the line back so the caller can show subtitles.
    /// Returns None when the queue is empty.
    ///
    /// The sound is named, never played, in the console demo.
    pub fn speak_next(&mut self) -> Option<(SpokenLine, Vec<String>)> {
        let line = self.queue.next_line()?;
        if let Some(id) = &line.message_id {
            self.scheduler.acknowledge(&[id.as_str()]);
        }
        let mut announcements = vec![format!("Speaking: {}", line.text)];
        if let Some(event) = sound_for_line(&line) {
            match self.sound_pack.resolve(event) {
                Some(path) => announcements.push(format!(
                    "Sound that would play: {} ({})",
                    event.label(),
                    path.display()
                )),
                None => announcements.push(format!(
                    "Sound that would play: {}, but {} is missing from the {} pack, so silence.",
                    event.label(),
                    event.file_name(),
                    self.sound_pack.name()
                )),
            }
        }
        Some((line, announcements))
    }

    /// The current line finished. Clears subtitles state in the queue.
    pub fn finish_speaking(&mut self) {
        self.queue.finish_current();
    }

    /// Stop talking: interrupt the current line and clear the queue.
    /// Returns announcements in words.
    pub fn stop_talking(&mut self) -> Vec<String> {
        let interrupted = self.queue.interrupt_current();
        let cleared = self.queue.clear();
        let mut announcements = Vec::new();
        if let Some(line) = interrupted {
            announcements.push(format!("Stopped speaking: {}", line.text));
        }
        announcements.push(format!(
            "Cleared {cleared} queued {}.",
            if cleared == 1 { "line" } else { "lines" }
        ));
        announcements
    }

    /// Check in: summarise missed messages with the provider, or say
    /// plainly that no provider is configured. The batch is only
    /// taken when a provider exists, so missed messages are never
    /// thrown away by asking at the wrong time.
    ///
    /// On success the summary is queued as a high priority bot line
    /// with the summary sound, and usage is recorded.
    pub fn check_in(
        &mut self,
        brain: Option<&mut (dyn BrainProvider + '_)>,
        now_secs: u64,
    ) -> Vec<String> {
        let Some(brain) = brain else {
            return vec![
                "Check in unavailable: no summary provider configured. \
                 Set DECKHAND_API_KEY and DECKHAND_MODEL, or run with \
                 --fake-provider for the offline demo. Missed messages \
                 are kept, not discarded."
                    .to_string(),
            ];
        };
        if self.scheduler.pending_len() == 0 {
            return vec!["Check in: nothing missed. Chat behaved itself.".to_string()];
        }
        let batch = self.scheduler.take_batch(now_secs);
        let count = batch.len();
        match brain.summarise(&batch, &self.persona, &self.rules) {
            Ok(completion) => {
                record_completion(&mut self.usage, Purpose::Summary, &completion);
                self.queue.enqueue(SpokenLine::bot(
                    completion.text,
                    Priority::High,
                    now_secs,
                ));
                vec![format!(
                    "Check in summary of {count} missed {} queued.",
                    if count == 1 { "message" } else { "messages" }
                )]
            }
            Err(error) => {
                // Put the batch back. A failed summary must not eat
                // the messages it was meant to cover.
                self.scheduler.restore_batch(batch);
                vec![format!("Check in failed: {error}. Missed messages kept.")]
            }
        }
    }

    /// Ask the bot a question, with recent chat as context. Same
    /// plain refusal when no provider is configured.
    pub fn ask(
        &mut self,
        brain: Option<&mut (dyn BrainProvider + '_)>,
        question: &str,
        now_secs: u64,
    ) -> Vec<String> {
        let Some(brain) = brain else {
            return vec![
                "Ask unavailable: no provider configured. Set \
                 DECKHAND_API_KEY and DECKHAND_MODEL, or run with \
                 --fake-provider for the offline demo."
                    .to_string(),
            ];
        };
        match brain.answer(question, &self.recent, &self.persona, &self.rules) {
            Ok(completion) => {
                record_completion(&mut self.usage, Purpose::Answer, &completion);
                self.queue.enqueue(SpokenLine::bot(
                    completion.text,
                    Priority::High,
                    now_secs,
                ));
                vec!["Answer queued.".to_string()]
            }
            Err(error) => vec![format!("Ask failed: {error}.")],
        }
    }

    /// Synthesise a line with the TTS provider when the caller opted
    /// in. The console demo plays no audio, so this reports the
    /// format and size in words and records usage.
    pub fn synthesise_line(
        &mut self,
        tts: &mut (dyn TtsProvider + '_),
        line: &SpokenLine,
    ) -> Vec<String> {
        match tts.synthesise(&line.text) {
            Ok(audio) => {
                record_tts(&mut self.usage, &audio);
                vec![format!(
                    "Text to speech: {} bytes of {}, {} characters. Not played in the console demo.",
                    audio.bytes.len(),
                    audio.format,
                    audio.characters
                )]
            }
            Err(error) => vec![format!("Text to speech failed: {error}.")],
        }
    }

    /// Usage lines for the console, same words as the Usage tab.
    pub fn usage_lines(&self) -> Vec<String> {
        self.usage.describe_lines()
    }
}

/// Which sound a spoken line makes. Bot summary and answer lines get
/// the summary sound; chat lines follow the sounds crate mapping.
pub fn sound_for_line(line: &SpokenLine) -> Option<SoundEvent> {
    if line.source == Source::Bot {
        return Some(SoundEvent::Summary);
    }
    SoundEvent::for_kind(line.kind)
}

/// Synthetic chat for `--demo`, so the whole pipeline can be proven
/// offline: ordinary chat, a donation that jumps the queue, a
/// moderator, a Mastodon mention, and a blocked word.
pub fn demo_messages(now_secs: u64) -> Vec<Message> {
    let mut donation = Message::new(
        "demo-3",
        Source::YouTube,
        "George Wu",
        "keep it up, chips for everyone",
        MessageKind::Donation,
        now_secs,
    );
    donation.amount_minor = Some(1050);
    vec![
        Message::new(
            "demo-1",
            Source::YouTube,
            "Viewer One",
            "hello from the demo",
            MessageKind::Chat,
            now_secs,
        ),
        Message::new(
            "demo-2",
            Source::YouTube,
            "Viewer Two",
            "what game is this",
            MessageKind::Chat,
            now_secs,
        ),
        donation,
        Message::new(
            "demo-4",
            Source::YouTube,
            "Mod Person",
            "be nice in chat please",
            MessageKind::Moderator,
            now_secs,
        ),
        Message::new(
            "demo-5",
            Source::Mastodon,
            "Chloe",
            "the deckhand lives",
            MessageKind::Mention,
            now_secs,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use deckhand_providers::{FakeBrain, FakeTts};
    use std::path::PathBuf;

    fn pipeline() -> Pipeline {
        // A pack folder that does not exist: sounds resolve to
        // silence and get named as missing, deterministically.
        Pipeline::new(SoundPack::new(PathBuf::from("no-such-pack")))
    }

    #[test]
    fn demo_flow_speaks_in_priority_order_and_names_sounds() {
        let mut pipe = pipeline();
        for message in demo_messages(100) {
            assert!(pipe.ingest(message, 100).is_empty());
        }
        let mut spoken = Vec::new();
        while let Some((line, announcements)) = pipe.speak_next() {
            assert!(announcements[0].starts_with("Speaking: "));
            assert!(
                announcements.iter().any(|a| a.contains("Sound that would play")),
                "sound not named: {announcements:?}"
            );
            spoken.push(line.text);
            pipe.finish_speaking();
        }
        // Donation first, then moderator and mention, then chat.
        assert!(spoken[0].contains("George Wu donated 10.50"), "{spoken:?}");
        assert!(spoken[1].contains("Mod Person"), "{spoken:?}");
        assert!(spoken[2].contains("Chloe on Mastodon"), "{spoken:?}");
        assert_eq!(spoken.len(), 5);
    }

    #[test]
    fn check_in_without_provider_says_so_and_keeps_messages() {
        let mut pipe = pipeline();
        pipe.ingest(demo_messages(100).remove(0), 100);
        let announcements = pipe.check_in(None, 100);
        assert!(announcements[0].contains("no summary provider configured"));
        assert_eq!(pipe.scheduler.pending_len(), 1, "batch must be kept");
    }

    #[test]
    fn check_in_with_fake_provider_queues_summary_and_records_usage() {
        let mut pipe = pipeline();
        // Ingest without speaking, so both stay missed.
        let mut messages = demo_messages(100);
        pipe.ingest(messages.remove(0), 100);
        pipe.ingest(messages.remove(0), 100);
        // Clear the speech queue so the summary is next; missed
        // messages stay in the scheduler.
        pipe.queue.clear();
        let mut brain = FakeBrain::default();
        let announcements = pipe.check_in(Some(&mut brain), 100);
        assert!(announcements[0].contains("summary of 2 missed messages"));
        let (line, _) = pipe.speak_next().unwrap();
        assert!(line.text.contains("Fake summary of 2 messages"));
        assert_eq!(line.source, Source::Bot);
        assert_eq!(pipe.usage.purpose("summary").unwrap().calls, 1);
        assert_eq!(pipe.scheduler.pending_len(), 0);
    }

    #[test]
    fn spoken_messages_are_acknowledged_out_of_check_in() {
        let mut pipe = pipeline();
        pipe.ingest(demo_messages(100).remove(0), 100);
        let _ = pipe.speak_next().unwrap();
        pipe.finish_speaking();
        let mut brain = FakeBrain::default();
        let announcements = pipe.check_in(Some(&mut brain), 100);
        assert!(announcements[0].contains("nothing missed"));
        assert_eq!(brain.summary_calls, 0, "no provider call for empty batch");
    }

    #[test]
    fn failed_check_in_keeps_missed_messages() {
        use deckhand_providers::ProviderError;
        struct FailingBrain;
        impl BrainProvider for FailingBrain {
            fn summarise(
                &mut self,
                _messages: &[Message],
                _persona: &Persona,
                _rules: &StandingRules,
            ) -> Result<deckhand_providers::Completion, ProviderError> {
                Err(ProviderError::Http("connection refused".to_string()))
            }
            fn answer(
                &mut self,
                _question: &str,
                _recent: &[Message],
                _persona: &Persona,
                _rules: &StandingRules,
            ) -> Result<deckhand_providers::Completion, ProviderError> {
                Err(ProviderError::Http("connection refused".to_string()))
            }
            fn name(&self) -> &str {
                "Failing"
            }
        }
        let mut pipe = pipeline();
        pipe.ingest(demo_messages(100).remove(0), 100);
        let mut brain = FailingBrain;
        let announcements = pipe.check_in(Some(&mut brain), 100);
        assert!(announcements[0].contains("Check in failed"));
        assert_eq!(pipe.scheduler.pending_len(), 1, "batch restored");
    }

    #[test]
    fn ask_without_provider_says_so_plainly() {
        let mut pipe = pipeline();
        let announcements = pipe.ask(None, "what happened", 100);
        assert!(announcements[0].contains("no provider configured"));
    }

    #[test]
    fn ask_with_fake_provider_queues_answer() {
        let mut pipe = pipeline();
        let mut brain = FakeBrain::default();
        let announcements = pipe.ask(Some(&mut brain), "are we live", 100);
        assert_eq!(announcements, ["Answer queued."]);
        let (line, _) = pipe.speak_next().unwrap();
        assert!(line.text.contains("Fake answer to: are we live"));
        assert_eq!(pipe.usage.purpose("answer").unwrap().calls, 1);
    }

    #[test]
    fn blocked_word_is_filtered_and_announced() {
        let mut pipe = pipeline();
        pipe.filters.blocked_words.push("spoiler".to_string());
        let message = Message::new(
            "x1",
            Source::YouTube,
            "Viewer",
            "big spoiler here",
            MessageKind::Chat,
            100,
        );
        let announcements = pipe.ingest(message, 100);
        assert!(announcements[0].contains("blocked word spoiler"));
        assert!(pipe.speak_next().is_none());
    }

    #[test]
    fn stop_talking_interrupts_and_clears() {
        let mut pipe = pipeline();
        for message in demo_messages(100) {
            pipe.ingest(message, 100);
        }
        let _ = pipe.speak_next().unwrap();
        let announcements = pipe.stop_talking();
        assert!(announcements[0].starts_with("Stopped speaking:"));
        assert!(announcements[1].contains("Cleared 4 queued lines"));
        assert!(pipe.speak_next().is_none());
    }

    #[test]
    fn tts_line_reports_bytes_and_records_usage() {
        let mut pipe = pipeline();
        pipe.ingest(demo_messages(100).remove(0), 100);
        let (line, _) = pipe.speak_next().unwrap();
        let mut tts = FakeTts::default();
        let announcements = pipe.synthesise_line(&mut tts, &line);
        assert!(announcements[0].contains("Not played in the console demo"));
        assert_eq!(pipe.usage.tts_characters, line.text.chars().count() as u64);
    }

    #[test]
    fn snark_defaults_to_full_in_pipeline() {
        assert_eq!(pipeline().persona.snark, deckhand_core::SnarkLevel::Full);
    }
}
