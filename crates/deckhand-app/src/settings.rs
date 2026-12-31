//! Settings, saved as JSON in `%APPDATA%\Galactic Deckhand\settings.json`, and
//! secrets, which only ever go in Windows Credential Manager. See
//! `docs/config.md`.

use deckhand_core::{Persona, SnarkLevel};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use windows::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
    CredWriteW,
};
use windows::core::{PCWSTR, PWSTR};

/// What is read aloud.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub enum ReadingMode {
    EveryMessage,
    SummariesOnly,
    #[default]
    Both,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub enum Snark {
    Off,
    Mild,
    #[default]
    Full,
}

impl From<Snark> for SnarkLevel {
    fn from(snark: Snark) -> Self {
        match snark {
            Snark::Off => Self::Off,
            Snark::Mild => Self::Mild,
            Snark::Full => Self::Full,
        }
    }
}

/// What writes summaries and answers.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub enum Brain {
    #[default]
    OpenAi,
    Cloudflare,
    /// Anything that speaks OpenAI's language, such as Ollama.
    Other,
}

/// What speaks as Deckhand.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub enum VoiceEngine {
    /// A voice installed in Windows: free, and works without a key.
    #[default]
    Windows,
    /// The streamer's own NVDA, JAWS or Narrator.
    ScreenReader,
    #[serde(alias = "Provider")]
    OpenAi,
    Google,
    Polly,
    ElevenLabs,
    /// Anything with OpenAI's old speech endpoint, such as a local server.
    Other,
}

/// What turns the streamer's speech into words.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub enum Transcriber {
    /// Whisper, which is free and needs its model downloaded.
    #[default]
    ThisPc,
    #[serde(alias = "Provider")]
    OpenAi,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    pub youtube_link: String,
    /// An AudioPub username, or a link to a stream there.
    pub audiopub: String,
    /// Which sources are read, of those that are set up.
    pub read_youtube: bool,
    pub read_audiopub: bool,
    pub read_mastodon: bool,
    pub reading_mode: ReadingMode,
    /// What the streamer calls the bot.
    pub name: String,
    pub snark: Snark,

    pub save_log: bool,
    /// Whether to look for a new version each time Deckhand starts.
    pub check_for_updates: bool,

    /// Volumes on the stream output, in percent.
    pub voice_volume: u32,
    pub cue_volume: u32,
    pub subtitles: bool,
    pub subtitle_size: u32,
    pub subtitles_at_top: bool,
    pub overlay_port: u16,
    /// Whether other devices on the network can reach the dashboard.
    pub phone_dashboard: bool,

    pub rules: Vec<String>,
    pub blocked_words: Vec<String>,
    pub blocked_users: Vec<String>,
    pub strip_urls: bool,
    pub max_spoken_length: usize,

    /// Empty for the Windows default.
    pub playback_device: String,
    /// Empty for no separate stream output.
    pub stream_device: String,
    pub sound_pack: String,
    /// Empty for the Windows default.
    pub microphone: String,
    /// The global hotkey for talking to Deckhand, or "none".
    pub talk_hotkey: String,

    pub brain: Brain,
    pub openai_model: String,
    pub cloudflare_account: String,
    pub cloudflare_model: String,
    /// The address of the other OpenAI compatible service, which the brain
    /// and the voice can both use.
    pub other_url: String,
    pub other_model: String,
    pub transcriber: Transcriber,
    /// Which of `whisper::MODELS` to use.
    pub whisper_model: usize,
    pub openai_transcription_model: String,
    pub input_cents_per_million: f64,
    pub output_cents_per_million: f64,
    pub summary_interval_secs: u64,
    pub summary_count: usize,

    pub voice_engine: VoiceEngine,
    /// Empty for the Windows default voice.
    pub windows_voice: String,
    pub windows_voice_rate: i32,
    pub openai_voice: String,
    pub openai_speech_model: String,
    pub google_voice: String,
    /// The voice and its engine, such as "Amy/neural".
    pub polly_voice: String,
    pub aws_region: String,
    pub elevenlabs_voice: String,
    pub elevenlabs_model: String,
    pub other_voice: String,
    pub other_speech_model: String,

    pub queue_length: usize,
    pub catch_up_secs: u64,
}

impl Default for Settings {
    fn default() -> Self {
        let provider = deckhand_providers::OpenAiConfig::default();
        Self {
            youtube_link: String::new(),
            audiopub: String::new(),
            read_youtube: true,
            read_audiopub: true,
            read_mastodon: true,
            reading_mode: ReadingMode::default(),
            name: Persona::DEFAULT_NAME.into(),
            snark: Snark::default(),
            save_log: true,
            check_for_updates: true,
            voice_volume: 100,
            cue_volume: 100,
            subtitles: true,
            subtitle_size: 48,
            subtitles_at_top: false,
            overlay_port: 8765,
            phone_dashboard: false,
            rules: Vec::new(),
            blocked_words: Vec::new(),
            blocked_users: Vec::new(),
            strip_urls: true,
            max_spoken_length: 280,
            playback_device: String::new(),
            stream_device: String::new(),
            sound_pack: "Default".into(),
            microphone: String::new(),
            talk_hotkey: "Ctrl+Alt+Shift+D".into(),
            brain: Brain::default(),
            openai_model: provider.model,
            cloudflare_account: String::new(),
            cloudflare_model: "@cf/google/gemma-4-26b-a4b-it".into(),
            // Ollama's.
            other_url: "http://localhost:11434/v1".into(),
            other_model: String::new(),
            transcriber: Transcriber::default(),
            whisper_model: 0,
            openai_transcription_model: provider.transcription_model,
            input_cents_per_million: 0.0,
            output_cents_per_million: 0.0,
            summary_interval_secs: 300,
            summary_count: 25,
            voice_engine: VoiceEngine::default(),
            windows_voice: String::new(),
            windows_voice_rate: 0,
            openai_voice: "marin".into(),
            openai_speech_model: "gpt-realtime-2.1-mini".into(),
            google_voice: String::new(),
            polly_voice: "Amy/neural".into(),
            aws_region: "us-east-1".into(),
            elevenlabs_voice: String::new(),
            elevenlabs_model: "eleven_flash_v2_5".into(),
            other_voice: String::new(),
            other_speech_model: String::new(),
            queue_length: 20,
            catch_up_secs: 120,
        }
    }
}

/// `%APPDATA%\Galactic Deckhand`.
pub fn folder() -> PathBuf {
    dirs::config_dir().unwrap_or_default().join("Galactic Deckhand")
}

impl Settings {
    pub fn persona(&self) -> Persona {
        Persona { name: self.name.clone(), snark: self.snark.into() }
    }

    /// The voice chosen for the engine in use, as the engine calls it. A
    /// screen reader has its own.
    pub fn voice(&mut self) -> Option<&mut String> {
        Some(match self.voice_engine {
            VoiceEngine::ScreenReader => return None,
            VoiceEngine::Windows => &mut self.windows_voice,
            VoiceEngine::OpenAi => &mut self.openai_voice,
            VoiceEngine::Google => &mut self.google_voice,
            VoiceEngine::Polly => &mut self.polly_voice,
            VoiceEngine::ElevenLabs => &mut self.elevenlabs_voice,
            VoiceEngine::Other => &mut self.other_voice,
        })
    }

    /// The speech model for the engine in use, for those with a choice.
    pub fn speech_model(&mut self) -> Option<&mut String> {
        Some(match self.voice_engine {
            VoiceEngine::OpenAi => &mut self.openai_speech_model,
            VoiceEngine::ElevenLabs => &mut self.elevenlabs_model,
            VoiceEngine::Other => &mut self.other_speech_model,
            _ => return None,
        })
    }

    /// The model that writes summaries and answers.
    pub fn brain_model(&mut self) -> &mut String {
        match self.brain {
            Brain::OpenAi => &mut self.openai_model,
            Brain::Cloudflare => &mut self.cloudflare_model,
            Brain::Other => &mut self.other_model,
        }
    }

    /// The saved settings, or the defaults and what to tell the user about it.
    pub fn load(folder: &Path) -> (Self, Option<String>) {
        let path = folder.join("settings.json");
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (
                    Self::default(),
                    Some("No saved settings, so Deckhand is using the defaults.".into()),
                );
            }
            Err(error) => {
                return (
                    Self::default(),
                    Some(format!(
                        "Couldn't read the settings, so Deckhand is using the defaults: {error}"
                    )),
                );
            }
        };
        match serde_json::from_str(&text) {
            Ok(settings) => (settings, None),
            Err(_) => {
                // Kept, since the next save replaces the file.
                let _ = std::fs::copy(&path, folder.join("settings.damaged.json"));
                (
                    Self::default(),
                    Some(
                        "The settings file is damaged, so Deckhand is using the defaults. \
                         The old file is kept as settings.damaged.json."
                            .into(),
                    ),
                )
            }
        }
    }

    pub fn save(&self, folder: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(folder)
            .and_then(|()| std::fs::write(folder.join("settings.json"), text))
            .map_err(|e| format!("Couldn't save the settings: {e}"))
    }
}

/// The secrets Deckhand keeps, by their names in Credential Manager.
#[derive(Clone, Copy)]
pub enum Secret {
    OpenAiKey,
    CloudflareToken,
    OtherKey,
    GoogleKey,
    AwsKeyId,
    AwsSecret,
    ElevenLabsKey,
    MastodonAccount,
    /// The dashboard's sign-in code, and what signed in phones hold.
    DashboardAccess,
}

impl Secret {
    fn target(self) -> &'static str {
        match self {
            Secret::OpenAiKey => "Galactic Deckhand: OpenAI API key",
            Secret::CloudflareToken => "Galactic Deckhand: Cloudflare API token",
            Secret::OtherKey => "Galactic Deckhand: OpenAI compatible API key",
            Secret::GoogleKey => "Galactic Deckhand: Google Cloud API key",
            Secret::AwsKeyId => "Galactic Deckhand: AWS access key ID",
            Secret::AwsSecret => "Galactic Deckhand: AWS secret access key",
            Secret::ElevenLabsKey => "Galactic Deckhand: ElevenLabs API key",
            Secret::MastodonAccount => "Galactic Deckhand: Mastodon account",
            Secret::DashboardAccess => "Galactic Deckhand: dashboard sign-in",
        }
    }

    pub fn read(self) -> Option<String> {
        read_credential(self.target())
    }

    /// Saves the secret, or forgets it if it's empty.
    pub fn store(self, secret: &str) -> Result<(), String> {
        store_credential(self.target(), secret)
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn read_credential(target: &str) -> Option<String> {
    let target = wide(target);
    let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
    unsafe {
        CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut credential).ok()?;
        let size = (*credential).CredentialBlobSize as usize;
        let secret = (size > 0).then(|| {
            let blob = std::slice::from_raw_parts((*credential).CredentialBlob, size);
            String::from_utf8_lossy(blob).into_owned()
        });
        CredFree(credential as *const _);
        secret
    }
}

fn store_credential(target: &str, secret: &str) -> Result<(), String> {
    let mut target = wide(target);
    if secret.is_empty() {
        // Failing means there was nothing to forget.
        let _ = unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) };
        return Ok(());
    }
    let mut user = wide("Galactic Deckhand");
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        UserName: PWSTR(user.as_mut_ptr()),
        CredentialBlobSize: secret.len() as u32,
        CredentialBlob: secret.as_ptr() as *mut u8,
        // Kept on this computer for this Windows user; it does not roam.
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    unsafe { CredWriteW(&credential, 0) }
        .map_err(|e| format!("Windows Credential Manager wouldn't save it: {}", e.message()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("deckhand-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn settings_survive_a_save_and_load() {
        let folder = test_folder("round-trip");
        let (mut settings, notice) = Settings::load(&folder);
        assert_eq!(settings, Settings::default());
        assert!(notice.unwrap().contains("defaults"));
        settings.rules.push("No spoilers".into());
        settings.snark = Snark::Mild;
        settings.save(&folder).unwrap();
        assert_eq!(Settings::load(&folder), (settings, None));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn settings_from_before_there_were_services_still_load() {
        let old = r#"{"voice_engine":"Provider","transcriber":"Provider","model":"gpt-4o-mini"}"#;
        let settings: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(settings.voice_engine, VoiceEngine::OpenAi);
        assert_eq!(settings.transcriber, Transcriber::OpenAi);
        // That model closes in January 2027.
        assert_eq!(settings.openai_model, Settings::default().openai_model);
    }

    #[test]
    fn a_damaged_file_is_said_so_and_kept() {
        let folder = test_folder("damaged");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("settings.json"), "{ nope").unwrap();
        let (settings, notice) = Settings::load(&folder);
        assert_eq!(settings, Settings::default());
        assert!(notice.unwrap().contains("damaged"));
        assert!(folder.join("settings.damaged.json").exists());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn secrets_are_kept_in_credential_manager() {
        let target = "Galactic Deckhand: automated test";
        store_credential(target, "not a real key").unwrap();
        assert_eq!(read_credential(target).as_deref(), Some("not a real key"));
        store_credential(target, "").unwrap();
        assert_eq!(read_credential(target), None);
    }
}
