//! Sound packs for Galactic Deckhand.
//!
//! The sounds carry over from LiveChatter, same files, same names:
//! chat, donation, error, moderator, start, stop, summary, verified.
//! Alex said on 30 December 2026 to use the same ones, and extras
//! can be figured out later.
//!
//! This crate is mapping and resolution only. It decides which file
//! an event should play and whether that file exists. Playback is
//! left for the app crate, where the Windows audio choice belongs,
//! so nothing here drags an audio dependency into the core logic.
//!
//! A sound pack is a folder of wav files named after the events:
//!
//! ```text
//! sounds/
//!   Default/
//!     chat.wav  donation.wav  error.wav  moderator.wav
//!     start.wav stop.wav      summary.wav verified.wav
//! ```
//!
//! A missing file is silence, never a crash. A half-finished custom
//! pack still works; the events without files just make no sound,
//! and [`SoundPack::missing`] lists them so settings can say so in
//! words instead of failing quietly.

use std::path::{Path, PathBuf};

use deckhand_core::{Message, MessageKind};

/// Something that can make a sound. Names match the LiveChatter
/// files exactly, so old packs keep working.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundEvent {
    Chat,
    Donation,
    Error,
    Moderator,
    Start,
    Stop,
    Summary,
    Verified,
}

impl SoundEvent {
    pub const ALL: [SoundEvent; 8] = [
        SoundEvent::Chat,
        SoundEvent::Donation,
        SoundEvent::Error,
        SoundEvent::Moderator,
        SoundEvent::Start,
        SoundEvent::Stop,
        SoundEvent::Summary,
        SoundEvent::Verified,
    ];

    /// File stem inside the pack folder, without extension.
    pub fn file_stem(self) -> &'static str {
        match self {
            SoundEvent::Chat => "chat",
            SoundEvent::Donation => "donation",
            SoundEvent::Error => "error",
            SoundEvent::Moderator => "moderator",
            SoundEvent::Start => "start",
            SoundEvent::Stop => "stop",
            SoundEvent::Summary => "summary",
            SoundEvent::Verified => "verified",
        }
    }

    pub fn file_name(self) -> String {
        format!("{}.wav", self.file_stem())
    }

    /// Words for settings and logs.
    pub fn label(self) -> &'static str {
        match self {
            SoundEvent::Chat => "Chat message",
            SoundEvent::Donation => "Donation",
            SoundEvent::Error => "Error",
            SoundEvent::Moderator => "Moderator message",
            SoundEvent::Start => "Started",
            SoundEvent::Stop => "Stopped",
            SoundEvent::Summary => "Summary",
            SoundEvent::Verified => "Verified message",
        }
    }

    /// Which sound a message makes, if any. Ordinary chat gets the
    /// chat sound; money and moderators get their own; mentions and
    /// replies use the chat sound until Alex picks extras, because
    /// inventing sounds he has not chosen would be guessing.
    pub fn for_message(message: &Message) -> Option<SoundEvent> {
        Self::for_kind(message.kind)
    }

    pub fn for_kind(kind: MessageKind) -> Option<SoundEvent> {
        match kind {
            MessageKind::Donation | MessageKind::Membership => Some(SoundEvent::Donation),
            MessageKind::Verified => Some(SoundEvent::Verified),
            MessageKind::Moderator | MessageKind::Owner => Some(SoundEvent::Moderator),
            MessageKind::Chat | MessageKind::Mention | MessageKind::Reply => {
                Some(SoundEvent::Chat)
            }
            // System lines are the bot itself. Summary and error
            // sounds are triggered by the app explicitly, not here.
            MessageKind::System => None,
        }
    }
}

/// A folder of event sounds, for example `sounds/Default`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundPack {
    folder: PathBuf,
}

impl SoundPack {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }

    /// The pack that ships with Deckhand, relative to the app folder:
    /// `sounds/Default`, carried over from LiveChatter.
    pub fn default_pack() -> Self {
        Self::new(Path::new("sounds").join("Default"))
    }

    /// A named pack under a sounds root, for example
    /// `SoundPack::named("sounds", "Retro")` is `sounds/Retro`.
    pub fn named(root: impl AsRef<Path>, name: &str) -> Self {
        Self::new(root.as_ref().join(name))
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn name(&self) -> String {
        self.folder
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "sound pack".to_string())
    }

    /// The file for an event, whether or not it exists.
    pub fn path_for(&self, event: SoundEvent) -> PathBuf {
        self.folder.join(event.file_name())
    }

    /// The file to play, or None for silence. Missing files and
    /// missing folders both mean silence, never an error.
    pub fn resolve(&self, event: SoundEvent) -> Option<PathBuf> {
        let path = self.path_for(event);
        path.is_file().then_some(path)
    }

    /// Resolve straight from a message. None means no sound, either
    /// because the kind has none or the file is missing.
    pub fn resolve_message(&self, message: &Message) -> Option<PathBuf> {
        self.resolve(SoundEvent::for_message(message)?)
    }

    /// Events with no file in this pack, for settings to report.
    pub fn missing(&self) -> Vec<SoundEvent> {
        SoundEvent::ALL
            .into_iter()
            .filter(|event| self.resolve(*event).is_none())
            .collect()
    }

    pub fn is_complete(&self) -> bool {
        self.missing().is_empty()
    }

    /// One spoken-friendly line about the pack, content first.
    pub fn describe(&self) -> String {
        let missing = self.missing();
        if missing.is_empty() {
            format!("{} sound pack, all {} sounds present.", self.name(), SoundEvent::ALL.len())
        } else {
            let names: Vec<&str> = missing.iter().map(|event| event.label()).collect();
            format!(
                "{} sound pack, missing {}: {}. Those events will be silent.",
                self.name(),
                missing.len(),
                names.join(", ")
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deckhand_core::Source;
    use std::fs;

    fn temp_pack(name: &str, files: &[&str]) -> SoundPack {
        let folder = std::env::temp_dir().join(format!(
            "deckhand-sounds-test-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        for file in files {
            fs::write(folder.join(file), b"not really a wav").unwrap();
        }
        SoundPack::new(folder)
    }

    #[test]
    fn names_match_livechatter_files() {
        let names: Vec<String> = SoundEvent::ALL.iter().map(|e| e.file_name()).collect();
        assert_eq!(
            names,
            [
                "chat.wav",
                "donation.wav",
                "error.wav",
                "moderator.wav",
                "start.wav",
                "stop.wav",
                "summary.wav",
                "verified.wav"
            ]
        );
        assert_eq!(
            SoundPack::default_pack().folder(),
            Path::new("sounds").join("Default").as_path()
        );
    }

    #[test]
    fn message_kinds_map_to_sounds() {
        assert_eq!(SoundEvent::for_kind(MessageKind::Chat), Some(SoundEvent::Chat));
        assert_eq!(
            SoundEvent::for_kind(MessageKind::Donation),
            Some(SoundEvent::Donation)
        );
        assert_eq!(
            SoundEvent::for_kind(MessageKind::Membership),
            Some(SoundEvent::Donation)
        );
        assert_eq!(
            SoundEvent::for_kind(MessageKind::Moderator),
            Some(SoundEvent::Moderator)
        );
        assert_eq!(
            SoundEvent::for_kind(MessageKind::Owner),
            Some(SoundEvent::Moderator)
        );
        assert_eq!(
            SoundEvent::for_kind(MessageKind::Mention),
            Some(SoundEvent::Chat)
        );
        assert_eq!(
            SoundEvent::for_kind(MessageKind::Verified),
            Some(SoundEvent::Verified)
        );
        assert_eq!(SoundEvent::for_kind(MessageKind::System), None);
    }

    #[test]
    fn missing_file_is_silence_not_crash() {
        let pack = temp_pack("partial", &["chat.wav"]);
        assert!(pack.resolve(SoundEvent::Chat).is_some());
        assert_eq!(pack.resolve(SoundEvent::Donation), None);
        assert_eq!(pack.missing().len(), 7);
        assert!(!pack.is_complete());
        assert!(pack.describe().contains("missing 7"));
        assert!(pack.describe().contains("silent"));

        let nowhere = SoundPack::new("/definitely/not/a/folder");
        assert_eq!(nowhere.resolve(SoundEvent::Chat), None);
        assert_eq!(nowhere.missing().len(), 8);
    }

    #[test]
    fn complete_pack_describes_itself() {
        let files: Vec<String> = SoundEvent::ALL.iter().map(|e| e.file_name()).collect();
        let refs: Vec<&str> = files.iter().map(String::as_str).collect();
        let pack = temp_pack("complete", &refs);
        assert!(pack.is_complete());
        assert!(pack.describe().contains("all 8 sounds present"));

        let message = Message::new(
            "1",
            Source::YouTube,
            "George",
            "thanks",
            MessageKind::Donation,
            0,
        );
        let resolved = pack.resolve_message(&message).unwrap();
        assert!(resolved.ends_with("donation.wav"));
    }

    #[test]
    fn shipped_default_pack_is_complete() {
        // The sounds carried over from LiveChatter, in the repo.
        let pack = SoundPack::new(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("sounds")
                .join("Default"),
        );
        assert!(pack.is_complete(), "{}", pack.describe());
    }
}
