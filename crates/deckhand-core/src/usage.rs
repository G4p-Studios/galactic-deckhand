//! Usage tracking for the Usage tab: AI calls, tokens and cost by
//! purpose, TTS characters, transcription minutes. Liam's LBot showed
//! about 33 cents partway through a stream; Deckhand users deserve the
//! same honesty about what the bot costs to run.

use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PurposeUsage {
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Cost in US cents, fractional allowed for cheap calls.
    pub cost_cents: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageTracker {
    by_purpose: BTreeMap<String, PurposeUsage>,
    pub tts_characters: u64,
    pub transcription_minutes: f64,
}

impl UsageTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one AI call, for example purpose "summary" or "answer".
    pub fn record_ai_call(
        &mut self,
        purpose: &str,
        input_tokens: u64,
        output_tokens: u64,
        cost_cents: f64,
    ) {
        let entry = self.by_purpose.entry(purpose.to_string()).or_default();
        entry.calls += 1;
        entry.input_tokens += input_tokens;
        entry.output_tokens += output_tokens;
        entry.cost_cents += cost_cents;
    }

    pub fn record_tts(&mut self, characters: u64) {
        self.tts_characters += characters;
    }

    pub fn record_transcription(&mut self, minutes: f64) {
        self.transcription_minutes += minutes;
    }

    pub fn purpose(&self, purpose: &str) -> Option<&PurposeUsage> {
        self.by_purpose.get(purpose)
    }

    pub fn purposes(&self) -> impl Iterator<Item = (&String, &PurposeUsage)> {
        self.by_purpose.iter()
    }

    pub fn total_calls(&self) -> u64 {
        self.by_purpose.values().map(|u| u.calls).sum()
    }

    pub fn total_tokens(&self) -> u64 {
        self.by_purpose
            .values()
            .map(|u| u.input_tokens + u.output_tokens)
            .sum()
    }

    pub fn total_cost_cents(&self) -> f64 {
        // Adding 0.0 normalises the -0.0 that an empty f64 sum
        // produces, so the Usage tab never reads "minus zero cents".
        self.by_purpose.values().map(|u| u.cost_cents).sum::<f64>() + 0.0
    }

    /// One line per purpose plus totals, ready for a list box.
    pub fn describe_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .by_purpose
            .iter()
            .map(|(purpose, u)| {
                format!(
                    "{}: {} calls, {} tokens, {:.2} cents",
                    purpose,
                    u.calls,
                    u.input_tokens + u.output_tokens,
                    u.cost_cents
                )
            })
            .collect();
        lines.push(format!(
            "Total: {} calls, {} tokens, {:.2} cents",
            self.total_calls(),
            self.total_tokens(),
            self.total_cost_cents()
        ));
        lines.push(format!("Text to speech: {} characters", self.tts_characters));
        lines.push(format!(
            "Transcription: {:.1} minutes",
            self.transcription_minutes
        ));
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_cost_by_purpose() {
        let mut u = UsageTracker::new();
        u.record_ai_call("summary", 1000, 200, 1.5);
        u.record_ai_call("summary", 500, 100, 0.75);
        u.record_ai_call("answer", 300, 50, 0.4);
        let summary = u.purpose("summary").unwrap();
        assert_eq!(summary.calls, 2);
        assert_eq!(summary.input_tokens, 1500);
        assert!((summary.cost_cents - 2.25).abs() < f64::EPSILON);
        assert_eq!(u.total_calls(), 3);
        assert_eq!(u.total_tokens(), 2150);
        assert!((u.total_cost_cents() - 2.65).abs() < 1e-9);
    }

    #[test]
    fn tracks_tts_and_transcription() {
        let mut u = UsageTracker::new();
        u.record_tts(120);
        u.record_tts(30);
        u.record_transcription(2.5);
        assert_eq!(u.tts_characters, 150);
        assert!((u.transcription_minutes - 2.5).abs() < f64::EPSILON);
        let lines = u.describe_lines();
        assert!(lines.iter().any(|l| l.contains("150 characters")));
        assert!(lines.iter().any(|l| l.contains("2.5 minutes")));
    }

    #[test]
    fn empty_tracker_describes_zeroes() {
        let u = UsageTracker::new();
        assert_eq!(u.total_calls(), 0);
        assert!(u.describe_lines()[0].contains("0 calls"));
    }
}
