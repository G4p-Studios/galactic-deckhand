//! Settings, saved as JSON in `%APPDATA%\Galactic Deckhand\settings.json`, and
//! secrets, which only ever go in Windows Credential Manager. See
//! `docs/config.md`.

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

impl From<Snark> for deckhand_core::SnarkLevel {
    fn from(snark: Snark) -> Self {
        match snark {
            Snark::Off => Self::Off,
            Snark::Mild => Self::Mild,
            Snark::Full => Self::Full,
        }
    }
}

/// What speaks as Deckhand.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub enum VoiceEngine {
    /// A voice installed in Windows: free, and works without a key.
    #[default]
    Windows,
    /// The AI provider's speech endpoint.
    Provider,
}

/// What turns the streamer's speech into words.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub enum Transcriber {
    /// Whisper, which is free and needs its model downloaded.
    #[default]
    ThisPc,
    Provider,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    pub youtube_link: String,
    /// Empty when Mastodon isn't used.
    pub mastodon_server: String,
    pub reading_mode: ReadingMode,
    pub snark: Snark,

    pub save_log: bool,

    /// Volumes on the stream output, in percent.
    pub voice_volume: u32,
    pub cue_volume: u32,
    pub subtitles: bool,
    pub subtitle_size: u32,
    pub subtitles_at_top: bool,
    pub overlay_port: u16,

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

    pub base_url: String,
    pub model: String,
    pub transcriber: Transcriber,
    /// Which of `whisper::MODELS` to use.
    pub whisper_model: usize,
    /// The AI provider's model for it.
    pub transcription_model: String,
    pub input_cents_per_million: f64,
    pub output_cents_per_million: f64,
    pub summary_interval_secs: u64,
    pub summary_count: usize,

    pub voice_engine: VoiceEngine,
    /// Empty for the Windows default voice.
    pub windows_voice: String,
    pub windows_voice_rate: i32,
    pub speech_model: String,
    pub speech_voice: String,

    pub queue_length: usize,
    pub catch_up_secs: u64,
}

impl Default for Settings {
    fn default() -> Self {
        let provider = deckhand_providers::OpenAiConfig::default();
        Self {
            youtube_link: String::new(),
            mastodon_server: String::new(),
            reading_mode: ReadingMode::default(),
            snark: Snark::default(),
            save_log: true,
            voice_volume: 100,
            cue_volume: 100,
            subtitles: true,
            subtitle_size: 48,
            subtitles_at_top: false,
            overlay_port: 8765,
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
            base_url: provider.base_url,
            model: provider.model,
            transcriber: Transcriber::default(),
            whisper_model: 0,
            transcription_model: provider.transcription_model,
            input_cents_per_million: 0.0,
            output_cents_per_million: 0.0,
            summary_interval_secs: 300,
            summary_count: 25,
            voice_engine: VoiceEngine::default(),
            windows_voice: String::new(),
            windows_voice_rate: 0,
            speech_model: provider.tts_model,
            speech_voice: provider.tts_voice,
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
    ProviderKey,
    MastodonToken,
}

impl Secret {
    fn target(self) -> &'static str {
        match self {
            Secret::ProviderKey => "Galactic Deckhand: OpenAI compatible API key",
            Secret::MastodonToken => "Galactic Deckhand: Mastodon access token",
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
