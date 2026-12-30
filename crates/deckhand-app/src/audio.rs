//! Sound output: Deckhand's voice and sound cues, on the streamer's own
//! playback device and, when one is chosen, on a second device for OBS to
//! capture.

use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::{Decoder, Device, DeviceSinkBuilder, MixerDeviceSink, Player, Source};
use std::fs::File;
use std::io::Cursor;
use std::path::Path;

/// The name Windows shows, such as "Speakers (USB Audio)". The short name alone
/// could be the same for two devices.
pub fn device_name(device: &Device) -> Option<String> {
    let description = device.description().ok()?;
    let full = description.extended().first().map(String::as_str);
    Some(full.unwrap_or(description.name()).to_string())
}

/// The names of the devices that can play sound.
pub fn output_devices() -> Vec<String> {
    let Ok(devices) = rodio::cpal::default_host().output_devices() else {
        return Vec::new();
    };
    let mut names: Vec<String> = devices.filter_map(|device| device_name(&device)).collect();
    names.sort();
    names.dedup();
    names
}

fn default_device() -> Option<String> {
    device_name(&rodio::cpal::default_host().default_output_device()?)
}

struct Output {
    device: MixerDeviceSink,
    voice: Option<Player>,
    is_stream: bool,
}

/// Opens a device by name, or the Windows default if the name is empty.
fn open(name: &str, is_stream: bool) -> Result<Output, String> {
    let device = if name.is_empty() {
        DeviceSinkBuilder::open_default_sink()
            .map_err(|e| format!("Couldn't open the Windows default playback device: {e}"))?
    } else {
        let device = rodio::cpal::default_host()
            .output_devices()
            .ok()
            .and_then(|mut all| all.find(|device| device_name(device).as_deref() == Some(name)))
            .ok_or_else(|| format!("{name} isn't connected"))?;
        DeviceSinkBuilder::from_device(device)
            .and_then(|builder| builder.open_stream())
            .map_err(|e| format!("Couldn't open {name}: {e}"))?
    };
    Ok(Output { device, voice: None, is_stream })
}

pub struct Audio {
    outputs: Vec<Output>,
    voice_volume: f32,
    cue_volume: f32,
}

impl Audio {
    /// No devices.
    pub fn none() -> Self {
        Self { outputs: Vec::new(), voice_volume: 1.0, cue_volume: 1.0 }
    }

    /// Opens the chosen devices, and says what happened with each. `stream` is
    /// empty for no stream output.
    pub fn open(playback: &str, stream: &str) -> (Self, Vec<Result<String, String>>) {
        let mut outputs = Vec::new();
        let mut said = Vec::new();
        let playback_name = if playback.is_empty() {
            default_device().unwrap_or_default()
        } else {
            playback.to_string()
        };
        let shared = !stream.is_empty() && stream == playback_name;
        if !stream.is_empty() {
            said.push(open(stream, true).map(|output| {
                outputs.push(output);
                format!("Stream output is {stream}.")
            }));
        }
        // Playing on the same device twice would only be louder.
        if shared && !outputs.is_empty() {
            said.push(Ok(
                "That's also your playback device, so Deckhand plays on it once.".into()
            ));
        } else {
            said.push(open(playback, false).map(|output| {
                outputs.push(output);
                format!("Playback device is {playback_name}.")
            }));
        }
        (Self { outputs, voice_volume: 1.0, cue_volume: 1.0 }, said)
    }

    /// Sets the stream output's volumes, in percent. The streamer's own
    /// playback device isn't affected.
    pub fn set_stream_volumes(&mut self, voice: u32, cues: u32) {
        self.voice_volume = voice as f32 / 100.0;
        self.cue_volume = cues as f32 / 100.0;
        for output in self.outputs.iter().filter(|output| output.is_stream) {
            if let Some(player) = &output.voice {
                player.set_volume(self.voice_volume);
            }
        }
    }

    /// Starts speaking, in place of anything already being said.
    pub fn say(&mut self, sound: &[u8]) -> Result<(), String> {
        if self.outputs.is_empty() {
            return Err("There's no playback device open. Choose one on the Devices tab.".into());
        }
        for output in &mut self.outputs {
            let decoded = Decoder::new(Cursor::new(sound.to_vec()))
                .map_err(|e| format!("Couldn't play the voice: {e}"))?;
            let player = Player::connect_new(output.device.mixer());
            player.set_volume(if output.is_stream { self.voice_volume } else { 1.0 });
            player.append(decoded);
            output.voice = Some(player);
        }
        Ok(())
    }

    pub fn is_talking(&self) -> bool {
        self.outputs
            .iter()
            .any(|output| output.voice.as_ref().is_some_and(|player| !player.empty()))
    }

    pub fn stop_talking(&mut self) {
        for output in &mut self.outputs {
            output.voice = None;
        }
    }

    /// Plays a sound cue alongside anything else. A file that's missing or
    /// can't be played is silence.
    pub fn cue(&self, path: &Path) {
        for output in &self.outputs {
            if let Some(decoded) = File::open(path).ok().and_then(|f| Decoder::try_from(f).ok()) {
                let volume = if output.is_stream { self.cue_volume } else { 1.0 };
                output.device.mixer().add(decoded.amplify(volume));
            }
        }
    }
}

/// Puts a WAV header on 16-bit mono samples.
pub fn wav(samples: &[u8], rate: u32) -> Vec<u8> {
    let size = samples.len() as u32;
    let mut file = Vec::with_capacity(44 + samples.len());
    file.extend(b"RIFF");
    file.extend((36 + size).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16u32.to_le_bytes());
    file.extend(1u16.to_le_bytes());
    file.extend(1u16.to_le_bytes());
    file.extend(rate.to_le_bytes());
    file.extend((rate * 2).to_le_bytes());
    file.extend(2u16.to_le_bytes());
    file.extend(16u16.to_le_bytes());
    file.extend(b"data");
    file.extend(size.to_le_bytes());
    file.extend(samples);
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sound_that_ships_can_be_played() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sounds/Default");
        for event in deckhand_sounds::SoundEvent::ALL {
            let file = File::open(folder.join(event.file_name())).unwrap();
            assert!(Decoder::try_from(file).is_ok(), "{} won't decode", event.file_name());
        }
    }

    #[test]
    fn a_device_that_is_not_there_is_said_so() {
        let error = open("No such device", true).err().unwrap();
        assert_eq!(error, "No such device isn't connected");
    }
}
