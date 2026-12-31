//! Summary, answer and text to speech providers for Galactic Deckhand.
//!
//! Two traits, one implementation each to start:
//!
//! - [`BrainProvider`] summarises missed chat and answers the streamer.
//! - [`TtsProvider`] turns a spoken line into audio bytes. Playback and
//!   device choice belong to the app crate, not here.
//!
//! [`OpenAiCompatible`] implements both over HTTP. One OpenAI compatible
//! endpoint covers OpenAI itself, Cloudflare Workers AI, and local
//! servers such as Ollama or LM Studio, so Deckhand does not need a
//! separate integration per vendor on day one.
//!
//! Keys are supplied by the caller and held only in memory. This crate
//! never reads or writes config files, and [`ApiKey`] refuses to print
//! itself, so a key cannot leak into a log or a screen reader
//! announcement by accident. Where keys live between runs is the app's
//! job: Windows Credential Manager, never plain JSON. See
//! `docs/config.md`.
//!
//! Personality is not decoration. Every prompt carries the snark level
//! instruction and the streamer's standing rules, because Liam toned
//! LBot down and his viewers mourned the jerk era. Deckhand defaults
//! to snark Full.
//!
//! Summaries must quote people exactly or not at all. Grouping that
//! misquotes people is a known LBot flaw, named by Liam himself, and
//! the summary prompt says so in as many words.
//!
//! Usage honesty: every completion reports tokens, and
//! [`record_completion`] and [`record_tts`] wire results straight into
//! the core [`UsageTracker`] behind the Usage tab.

pub mod services;

use std::fmt;
use std::time::Duration;

use deckhand_core::{Message, Persona, StandingRules, UsageTracker};

/// An API key, supplied by the caller, held in memory only.
///
/// Debug output is redacted and there is deliberately no Display, so
/// formatting a config or an error can never speak the key aloud.
#[derive(Clone)]
pub struct ApiKey(String);

impl ApiKey {
    pub fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }

    /// The raw key, for the Authorization header only. Crate-private
    /// so callers cannot pull it back out and store it somewhere daft.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(redacted)")
    }
}

/// What a provider call is for. Drives the prompt and the Usage tab
/// purpose label, so summary cost and answer cost stay separate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Summary,
    Answer,
}

impl Purpose {
    pub fn label(self) -> &'static str {
        match self {
            Purpose::Summary => "summary",
            Purpose::Answer => "answer",
        }
    }
}

/// One finished brain call: the text to speak, plus what it cost.
#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    pub text: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Cost in US cents. Zero when pricing is unknown, which the
    /// Usage tab shows as zero rather than inventing a number.
    pub cost_cents: f64,
}

/// Audio from a TTS call. The app decides how to play it and through
/// which device; this crate only fetches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechAudio {
    pub bytes: Vec<u8>,
    /// Container format, for example "mp3" or "wav".
    pub format: String,
    /// Characters sent, for usage tracking.
    pub characters: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    /// No key, or an empty one. Said plainly, never retried blindly.
    MissingKey,
    /// The provider answered with an error status or error object.
    /// The message is the provider's own words where available.
    Rejected(String),
    /// Network or HTTP transport failure.
    Http(String),
    /// The response did not contain what the API promises.
    Malformed(String),
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProviderError::MissingKey => {
                write!(f, "no API key configured for this provider")
            }
            ProviderError::Rejected(message) => write!(f, "provider rejected the request: {message}"),
            ProviderError::Http(message) => write!(f, "network: {message}"),
            ProviderError::Malformed(message) => {
                write!(f, "provider sent an unexpected response: {message}")
            }
        }
    }
}

impl std::error::Error for ProviderError {}

/// The bot's brain: summaries and answers.
///
/// Implementations must be usable from a worker thread while the UI
/// stays responsive, so `Send` is part of the contract.
pub trait BrainProvider: Send {
    /// Summarise a batch of missed, unacknowledged messages. The
    /// batch comes from the core summary scheduler, already deduped
    /// and filtered.
    fn summarise(
        &mut self,
        messages: &[Message],
        persona: &Persona,
        rules: &StandingRules,
    ) -> Result<Completion, ProviderError>;

    /// Answer a question from the streamer. `recent` is recent chat
    /// for context; it may be empty.
    fn answer(
        &mut self,
        question: &str,
        recent: &[Message],
        persona: &Persona,
        rules: &StandingRules,
    ) -> Result<Completion, ProviderError>;

    /// Name for settings and logs, for example "OpenAI compatible".
    fn name(&self) -> &str;
}

/// Text to speech. Returns audio bytes; playback is the app's job.
pub trait TtsProvider: Send {
    fn synthesise(&mut self, text: &str) -> Result<SpeechAudio, ProviderError>;

    fn name(&self) -> &str;
}

/// Speech to text, for talking to Deckhand.
pub trait TranscribeProvider: Send {
    /// The words in a WAV recording. Empty if there weren't any.
    fn transcribe(&mut self, wav: &[u8]) -> Result<String, ProviderError>;
}

/// Wire a brain completion into the Usage tab numbers.
pub fn record_completion(usage: &mut UsageTracker, purpose: Purpose, completion: &Completion) {
    usage.record_ai_call(
        purpose.label(),
        completion.input_tokens,
        completion.output_tokens,
        completion.cost_cents,
    );
}

/// Wire a TTS result into the Usage tab numbers.
pub fn record_tts(usage: &mut UsageTracker, audio: &SpeechAudio) {
    usage.record_tts(audio.characters);
}

/// The system prompt every brain call carries: who the bot is, the
/// snark level, the streamer's standing rules, and the quoting rule.
///
/// Kept as a pure function so tests can prove the personality and the
/// rules actually reach the provider, not just the settings screen.
pub fn system_prompt(purpose: Purpose, persona: &Persona, rules: &StandingRules) -> String {
    let name = &persona.name;
    let job = match purpose {
        Purpose::Summary => {
            "Summarise the chat messages the streamer missed, \
             grouped by topic, naming who said what. Keep it short enough \
             to speak aloud. Quote people exactly or not at all: never put \
             words in anyone's mouth, and never merge two people into one \
             quote. If nothing much happened, say so in one line."
        }
        Purpose::Answer => {
            "Answer the streamer's question directly and briefly, \
             in words that work spoken aloud. Use the recent chat for \
             context when it helps, and quote people exactly or not at all."
        }
    };
    let mut prompt = format!(
        "You are {name}, the broadcast assistant for a live streamer. When anyone \
         says {name}, they mean you. {job}\n\nPersonality: {}",
        persona.snark.prompt_instruction()
    );
    let rules_block = rules.prompt_block();
    if !rules_block.is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(&rules_block);
        prompt.push_str("\nStanding rules override your personality when they conflict.");
    }
    prompt
}

/// The user prompt for a summary: one line per message, source
/// labelled, display name first. Content before classification.
pub fn summary_prompt(messages: &[Message]) -> String {
    if messages.is_empty() {
        return "No new messages.".to_string();
    }
    let mut prompt = format!(
        "{} missed messages, oldest first:\n",
        messages.len()
    );
    for message in messages {
        prompt.push_str(&format!(
            "- {} on {}: {}\n",
            message.author,
            message.source.label(),
            message.text
        ));
    }
    prompt.trim_end().to_string()
}

/// The user prompt for an answer, with recent chat as context.
pub fn answer_prompt(question: &str, recent: &[Message]) -> String {
    if recent.is_empty() {
        return question.to_string();
    }
    let mut prompt = String::from("Recent chat, oldest first:\n");
    for message in recent {
        prompt.push_str(&format!(
            "- {} on {}: {}\n",
            message.author,
            message.source.label(),
            message.text
        ));
    }
    prompt.push_str(&format!("\nThe streamer asks: {question}"));
    prompt
}

/// Prices for cost tracking, in US cents per million tokens.
/// Zero means unknown; the Usage tab then shows tokens with zero
/// cost rather than a made-up number.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pricing {
    pub input_cents_per_million: f64,
    pub output_cents_per_million: f64,
}

impl Pricing {
    pub fn cost_cents(&self, input_tokens: u64, output_tokens: u64) -> f64 {
        (input_tokens as f64 * self.input_cents_per_million
            + output_tokens as f64 * self.output_cents_per_million)
            / 1_000_000.0
    }
}

/// Configuration for [`OpenAiCompatible`]. The key arrives from the
/// caller, in the app from Windows Credential Manager, in the console
/// demo from an environment variable. Never from a config file.
#[derive(Clone)]
pub struct OpenAiConfig {
    /// Base URL ending at the version segment, for example
    /// `https://api.openai.com/v1`. A trailing slash is forgiven.
    pub base_url: String,
    pub api_key: ApiKey,
    /// Chat model for summaries and answers.
    pub model: String,
    /// Speech model for TTS.
    pub tts_model: String,
    /// Voice name for TTS.
    pub tts_voice: String,
    /// Audio format to request, for example "mp3" or "wav".
    pub tts_format: String,
    /// Speech to text model.
    pub transcription_model: String,
    pub pricing: Pricing,
    pub timeout: Duration,
}

impl Default for OpenAiConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: ApiKey::new(""),
            model: "gpt-6-luna".to_string(),
            tts_model: "gpt-4o-mini-tts".to_string(),
            tts_voice: "alloy".to_string(),
            tts_format: "mp3".to_string(),
            transcription_model: "gpt-transcribe".to_string(),
            pricing: Pricing::default(),
            timeout: Duration::from_secs(60),
        }
    }
}

impl fmt::Debug for OpenAiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Hand-written so the key can never ride along in a debug dump.
        f.debug_struct("OpenAiConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key)
            .field("model", &self.model)
            .field("tts_model", &self.tts_model)
            .field("tts_voice", &self.tts_voice)
            .field("tts_format", &self.tts_format)
            .field("transcription_model", &self.transcription_model)
            .field("pricing", &self.pricing)
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// One OpenAI compatible endpoint serving as both brain and voice.
pub struct OpenAiCompatible {
    config: OpenAiConfig,
    agent: ureq::Agent,
}

impl OpenAiCompatible {
    pub fn new(config: OpenAiConfig) -> Self {
        let agent = build_agent(config.timeout);
        Self { config, agent }
    }

    pub fn config(&self) -> &OpenAiConfig {
        &self.config
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}/{}", self.config.base_url.trim_end_matches('/'), path)
    }

    fn require_key(&self) -> Result<(), ProviderError> {
        if self.config.api_key.is_empty() {
            Err(ProviderError::MissingKey)
        } else {
            Ok(())
        }
    }

    fn chat(
        &self,
        purpose: Purpose,
        user_prompt: &str,
        persona: &Persona,
        rules: &StandingRules,
    ) -> Result<Completion, ProviderError> {
        self.require_key()?;
        let request = build_chat_request(
            &self.config.model,
            &system_prompt(purpose, persona, rules),
            user_prompt,
        );
        let response = self
            .agent
            .post(&self.endpoint("chat/completions"))
            .header("Authorization", &format!("Bearer {}", self.config.api_key.expose()))
            .header("Content-Type", "application/json")
            .send_json(&request)
            .map_err(http_error)?;
        let value: serde_json::Value = serde_json::from_slice(&body(response)?)
            .map_err(|e| ProviderError::Malformed(format!("not JSON: {e}")))?;
        parse_chat_response(&value, self.config.pricing)
    }
}

impl BrainProvider for OpenAiCompatible {
    fn summarise(
        &mut self,
        messages: &[Message],
        persona: &Persona,
        rules: &StandingRules,
    ) -> Result<Completion, ProviderError> {
        self.chat(Purpose::Summary, &summary_prompt(messages), persona, rules)
    }

    fn answer(
        &mut self,
        question: &str,
        recent: &[Message],
        persona: &Persona,
        rules: &StandingRules,
    ) -> Result<Completion, ProviderError> {
        self.chat(Purpose::Answer, &answer_prompt(question, recent), persona, rules)
    }

    fn name(&self) -> &str {
        "OpenAI compatible"
    }
}

impl TtsProvider for OpenAiCompatible {
    fn synthesise(&mut self, text: &str) -> Result<SpeechAudio, ProviderError> {
        self.require_key()?;
        let request = build_tts_request(
            &self.config.tts_model,
            &self.config.tts_voice,
            &self.config.tts_format,
            text,
        );
        let response = self
            .agent
            .post(&self.endpoint("audio/speech"))
            .header("Authorization", &format!("Bearer {}", self.config.api_key.expose()))
            .header("Content-Type", "application/json")
            .send_json(&request)
            .map_err(http_error)?;
        let bytes = body(response)?;
        if bytes.is_empty() {
            return Err(ProviderError::Malformed(
                "speech response contained no audio".to_string(),
            ));
        }
        Ok(SpeechAudio {
            bytes,
            format: self.config.tts_format.clone(),
            characters: text.chars().count() as u64,
        })
    }

    fn name(&self) -> &str {
        "OpenAI compatible"
    }
}

impl TranscribeProvider for OpenAiCompatible {
    fn transcribe(&mut self, wav: &[u8]) -> Result<String, ProviderError> {
        use ureq::unversioned::multipart::{Form, Part};
        self.require_key()?;
        let recording = Part::bytes(wav)
            .file_name("question.wav")
            .mime_str("audio/wav")
            .map_err(http_error)?;
        let form = Form::new()
            .text("model", &self.config.transcription_model)
            .text("response_format", "json")
            .part("file", recording);
        let response = self
            .agent
            .post(&self.endpoint("audio/transcriptions"))
            .header("Authorization", &format!("Bearer {}", self.config.api_key.expose()))
            .send(form)
            .map_err(http_error)?;
        parse_transcription_response(&String::from_utf8_lossy(&body(response)?))
    }
}

/// The words in a transcription response.
pub fn parse_transcription_response(body: &str) -> Result<String, ProviderError> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|e| ProviderError::Malformed(format!("not JSON: {e}")))?;
    value
        .get("text")
        .and_then(|text| text.as_str())
        .map(|text| text.trim().to_string())
        .ok_or_else(|| ProviderError::Malformed("no text in the transcription".to_string()))
}

/// Build the chat completions request body. Pure, so tests can check
/// exactly what would be sent without touching the network.
pub fn build_chat_request(model: &str, system: &str, user: &str) -> serde_json::Value {
    serde_json::json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user },
        ],
    })
}

/// Build the speech request body. Pure, like [`build_chat_request`].
pub fn build_tts_request(model: &str, voice: &str, format: &str, text: &str) -> serde_json::Value {
    serde_json::json!({
        "model": model,
        "voice": voice,
        "input": text,
        "response_format": format,
    })
}

/// Parse a chat completions response. Unknown fields are ignored;
/// an error object becomes [`ProviderError::Rejected`] with the
/// provider's own message.
pub fn parse_chat_response(
    value: &serde_json::Value,
    pricing: Pricing,
) -> Result<Completion, ProviderError> {
    if let Some(error) = value.get("error") {
        let message = error
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("unknown provider error");
        return Err(ProviderError::Rejected(message.to_string()));
    }
    let text = value
        .pointer("/choices/0/message/content")
        .and_then(|c| c.as_str())
        .ok_or_else(|| {
            ProviderError::Malformed("no choices[0].message.content in response".to_string())
        })?
        .trim()
        .to_string();
    if text.is_empty() {
        return Err(ProviderError::Malformed(
            "provider returned an empty completion".to_string(),
        ));
    }
    let input_tokens = value
        .pointer("/usage/prompt_tokens")
        .and_then(|t| t.as_u64())
        .unwrap_or(0);
    let output_tokens = value
        .pointer("/usage/completion_tokens")
        .and_then(|t| t.as_u64())
        .unwrap_or(0);
    Ok(Completion {
        text,
        input_tokens,
        output_tokens,
        cost_cents: pricing.cost_cents(input_tokens, output_tokens),
    })
}

/// A response's body, or what the provider said was wrong. Providers put
/// the useful sentence there, for example a bad model name or an exhausted
/// quota. We never add the key to it.
fn body(mut response: ureq::http::Response<ureq::Body>) -> Result<Vec<u8>, ProviderError> {
    let status = response.status();
    let bytes = response
        .body_mut()
        .read_to_vec()
        .map_err(|e| ProviderError::Http(e.to_string()))?;
    if status.is_success() {
        Ok(bytes)
    } else {
        Err(ProviderError::Rejected(services::rejection(status.as_u16(), &bytes)))
    }
}

fn http_error(error: ureq::Error) -> ProviderError {
    ProviderError::Http(error.to_string())
}

fn build_agent(timeout: Duration) -> ureq::Agent {
    // The certificates Windows trusts. Ureq's default is its own list, which
    // Windows' TLS then fails to match, so nothing connects.
    let mut tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier);
    // Same SSL_CERT_FILE respect as the YouTube source: filtered
    // networks publish their CA bundle this way.
    if let Some(roots) = roots_from_ssl_cert_file() {
        tls = tls.root_certs(roots);
    }
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        // `body` reads what the refusal says.
        .http_status_as_error(false)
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

/// A brain that never touches the network. For tests and the console
/// demo's offline mode. It proves the wiring, queue to summary to
/// spoken line to usage, without a key or a bill.
#[derive(Debug, Default)]
pub struct FakeBrain {
    pub summary_calls: u64,
    pub answer_calls: u64,
    /// Last system prompt seen, so tests can prove snark and rules
    /// were injected.
    pub last_system_prompt: String,
    pub last_user_prompt: String,
}

impl BrainProvider for FakeBrain {
    fn summarise(
        &mut self,
        messages: &[Message],
        persona: &Persona,
        rules: &StandingRules,
    ) -> Result<Completion, ProviderError> {
        self.summary_calls += 1;
        self.last_system_prompt = system_prompt(Purpose::Summary, persona, rules);
        self.last_user_prompt = summary_prompt(messages);
        let text = if messages.is_empty() {
            "Nothing missed. Chat behaved itself, suspiciously.".to_string()
        } else {
            let names: Vec<&str> = messages.iter().map(|m| m.author.as_str()).collect();
            format!(
                "Fake summary of {} messages from {}. Nobody muzzled me.",
                messages.len(),
                names.join(", ")
            )
        };
        Ok(Completion {
            text,
            input_tokens: 100,
            output_tokens: 25,
            cost_cents: 0.0,
        })
    }

    fn answer(
        &mut self,
        question: &str,
        recent: &[Message],
        persona: &Persona,
        rules: &StandingRules,
    ) -> Result<Completion, ProviderError> {
        self.answer_calls += 1;
        self.last_system_prompt = system_prompt(Purpose::Answer, persona, rules);
        self.last_user_prompt = answer_prompt(question, recent);
        Ok(Completion {
            text: format!("Fake answer to: {question}"),
            input_tokens: 50,
            output_tokens: 10,
            cost_cents: 0.0,
        })
    }

    fn name(&self) -> &str {
        "Fake provider, offline"
    }
}

/// A voice that returns silent placeholder bytes. Proves the TTS
/// wiring and character counting without audio hardware or a bill.
#[derive(Debug, Default)]
pub struct FakeTts {
    pub calls: u64,
}

impl TtsProvider for FakeTts {
    fn synthesise(&mut self, text: &str) -> Result<SpeechAudio, ProviderError> {
        self.calls += 1;
        Ok(SpeechAudio {
            bytes: vec![0u8; 44],
            format: "wav".to_string(),
            characters: text.chars().count() as u64,
        })
    }

    fn name(&self) -> &str {
        "Fake provider, offline"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deckhand_core::SnarkLevel;

    fn persona(name: &str, snark: SnarkLevel) -> Persona {
        Persona { name: name.to_string(), snark }
    }
    use deckhand_core::{MessageKind, Source};

    fn msg(id: &str, author: &str, text: &str) -> Message {
        Message::new(id, Source::YouTube, author, text, MessageKind::Chat, 0)
    }

    #[test]
    fn api_key_never_prints_itself() {
        let key = ApiKey::new("sk-secret-value");
        assert_eq!(format!("{key:?}"), "ApiKey(redacted)");
        let config = OpenAiConfig {
            api_key: key,
            ..OpenAiConfig::default()
        };
        assert!(!format!("{config:?}").contains("sk-secret-value"));
    }

    #[test]
    fn system_prompt_carries_name_snark_rules_and_quoting_rule() {
        let mut rules = StandingRules::new();
        rules.add("No spoilers");
        let prompt = system_prompt(Purpose::Summary, &persona("Sample", SnarkLevel::Full), &rules);
        assert!(prompt.starts_with("You are Sample, "), "{prompt}");
        assert!(!prompt.contains("Deckhand"), "{prompt}");
        assert!(prompt.contains("snarky"), "snark instruction missing: {prompt}");
        assert!(prompt.contains("- No spoilers"), "rule missing: {prompt}");
        assert!(prompt.contains("Quote people exactly or not at all"));
        assert!(prompt.contains("Standing rules override"));

        let quiet = system_prompt(
            Purpose::Answer,
            &persona("Sample", SnarkLevel::Off),
            &StandingRules::new(),
        );
        assert!(quiet.contains("No jokes"));
        assert!(!quiet.contains("Standing rules from the streamer"));
    }

    #[test]
    fn summary_prompt_labels_source_and_author() {
        let messages = vec![
            msg("1", "George Wu", "hello"),
            Message::new("2", Source::Mastodon, "Chloe", "hi all", MessageKind::Mention, 0),
        ];
        let prompt = summary_prompt(&messages);
        assert!(prompt.contains("2 missed messages"));
        assert!(prompt.contains("- George Wu on YouTube: hello"));
        assert!(prompt.contains("- Chloe on Mastodon: hi all"));
        assert_eq!(summary_prompt(&[]), "No new messages.");
    }

    #[test]
    fn answer_prompt_includes_recent_context() {
        let recent = vec![msg("1", "George Wu", "what game is this")];
        let prompt = answer_prompt("what did George ask", &recent);
        assert!(prompt.contains("Recent chat"));
        assert!(prompt.contains("The streamer asks: what did George ask"));
        assert_eq!(answer_prompt("just this", &[]), "just this");
    }

    #[test]
    fn chat_request_shape() {
        let body = build_chat_request("some-model", "system words", "user words");
        assert_eq!(body["model"], "some-model");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][0]["content"], "system words");
        assert_eq!(body["messages"][1]["role"], "user");
        assert_eq!(body["messages"][1]["content"], "user words");
    }

    #[test]
    fn tts_request_shape() {
        let body = build_tts_request("tts-model", "alloy", "mp3", "hello chat");
        assert_eq!(body["model"], "tts-model");
        assert_eq!(body["voice"], "alloy");
        assert_eq!(body["input"], "hello chat");
        assert_eq!(body["response_format"], "mp3");
    }

    #[test]
    fn parse_chat_response_reads_text_usage_and_cost() {
        let value = serde_json::json!({
            "choices": [{ "message": { "role": "assistant", "content": "  Chat wants chips.  " } }],
            "usage": { "prompt_tokens": 1000, "completion_tokens": 200 }
        });
        let pricing = Pricing {
            input_cents_per_million: 15.0,
            output_cents_per_million: 60.0,
        };
        let completion = parse_chat_response(&value, pricing).unwrap();
        assert_eq!(completion.text, "Chat wants chips.");
        assert_eq!(completion.input_tokens, 1000);
        assert_eq!(completion.output_tokens, 200);
        // 1000*15 + 200*60 = 27000, over a million = 0.027 cents.
        assert!((completion.cost_cents - 0.027).abs() < 1e-9);
    }

    #[test]
    fn parse_chat_response_error_object_is_rejected_plainly() {
        let value = serde_json::json!({
            "error": { "message": "model not found", "type": "invalid_request_error" }
        });
        let error = parse_chat_response(&value, Pricing::default()).unwrap_err();
        assert_eq!(
            error,
            ProviderError::Rejected("model not found".to_string())
        );
        assert!(error.to_string().contains("model not found"));
    }

    #[test]
    fn parse_chat_response_missing_content_is_malformed() {
        let value = serde_json::json!({ "choices": [] });
        assert!(matches!(
            parse_chat_response(&value, Pricing::default()),
            Err(ProviderError::Malformed(_))
        ));
        let empty = serde_json::json!({
            "choices": [{ "message": { "content": "   " } }]
        });
        assert!(matches!(
            parse_chat_response(&empty, Pricing::default()),
            Err(ProviderError::Malformed(_))
        ));
    }

    #[test]
    fn missing_key_fails_before_any_network() {
        let mut provider = OpenAiCompatible::new(OpenAiConfig::default());
        let rules = StandingRules::new();
        assert_eq!(
            provider.summarise(&[], &Persona::default(), &rules),
            Err(ProviderError::MissingKey)
        );
        assert_eq!(
            provider.synthesise("hello"),
            Err(ProviderError::MissingKey)
        );
    }

    #[test]
    fn endpoint_forgives_trailing_slash() {
        let config = OpenAiConfig {
            base_url: "https://example.test/v1/".to_string(),
            ..OpenAiConfig::default()
        };
        let provider = OpenAiCompatible::new(config);
        assert_eq!(
            provider.endpoint("chat/completions"),
            "https://example.test/v1/chat/completions"
        );
    }

    #[test]
    fn fake_brain_proves_wiring_and_usage() {
        let mut brain = FakeBrain::default();
        let mut rules = StandingRules::new();
        rules.add("Be nice to first time chatters");
        let messages = vec![msg("1", "George Wu", "hello"), msg("2", "Chloe", "hi")];
        let completion = brain
            .summarise(&messages, &Persona::default(), &rules)
            .unwrap();
        assert!(completion.text.contains("2 messages"));
        assert!(brain.last_system_prompt.contains("snarky"));
        assert!(brain.last_system_prompt.contains("Be nice to first time chatters"));
        assert!(brain.last_user_prompt.contains("George Wu on YouTube: hello"));

        let mut usage = UsageTracker::new();
        record_completion(&mut usage, Purpose::Summary, &completion);
        let answer = brain
            .answer("what happened", &messages, &persona("Sample", SnarkLevel::Mild), &rules)
            .unwrap();
        record_completion(&mut usage, Purpose::Answer, &answer);
        assert_eq!(usage.purpose("summary").unwrap().calls, 1);
        assert_eq!(usage.purpose("answer").unwrap().calls, 1);
        assert_eq!(usage.total_calls(), 2);
        assert_eq!(brain.summary_calls, 1);
        assert_eq!(brain.answer_calls, 1);
    }

    #[test]
    fn fake_tts_counts_characters_into_usage() {
        let mut tts = FakeTts::default();
        let audio = tts.synthesise("hello chat").unwrap();
        assert_eq!(audio.characters, 10);
        assert!(!audio.bytes.is_empty());
        let mut usage = UsageTracker::new();
        record_tts(&mut usage, &audio);
        assert_eq!(usage.tts_characters, 10);
        assert_eq!(tts.calls, 1);
    }

    #[test]
    fn pricing_zero_means_unknown_not_invented() {
        assert_eq!(Pricing::default().cost_cents(10_000, 5_000), 0.0);
    }

    #[test]
    fn a_recording_is_uploaded_and_its_words_come_back() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap();
        let request = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            // The body ends with the form's closing boundary.
            while !request.ends_with(b"--\r\n") {
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0, "the upload stopped early");
                request.extend_from_slice(&buffer[..read]);
            }
            let body = r#"{"text":" What did I miss? "}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        let mut provider = OpenAiCompatible::new(OpenAiConfig {
            base_url: format!("http://{address}/v1"),
            api_key: ApiKey::new("test"),
            ..OpenAiConfig::default()
        });
        assert_eq!(provider.transcribe(b"RIFF sound").unwrap(), "What did I miss?");
        let request = request.join().unwrap();
        assert!(request.starts_with("POST /v1/audio/transcriptions "), "{request}");
        for part in ["name=\"model\"", "gpt-transcribe", "question.wav", "RIFF sound"] {
            assert!(request.contains(part), "{part} missing from {request}");
        }
    }

    #[test]
    fn a_transcription_without_text_is_malformed() {
        for body in ["nope", "{}"] {
            let result = parse_transcription_response(body);
            assert!(matches!(result, Err(ProviderError::Malformed(_))), "{body}");
        }
    }

    #[test]
    #[ignore = "needs the internet"]
    fn a_real_provider_refuses_a_wrong_key() {
        let mut provider = OpenAiCompatible::new(OpenAiConfig {
            api_key: ApiKey::new("not-a-key"),
            ..OpenAiConfig::default()
        });
        let error = provider.synthesise("hello").unwrap_err();
        assert!(error.to_string().contains("HTTP 401"), "{error}");
    }
}
