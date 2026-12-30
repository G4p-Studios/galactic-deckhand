//! Records what the streamer says to Deckhand. The microphone is only open
//! between starting and stopping, and the recording never touches the disk.

use crate::audio::device_name;
use rodio::Source;
use rodio::microphone::{MicrophoneBuilder, available_inputs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The longest recording. Forgetting to stop shouldn't cost much.
const LONGEST_SECS: usize = 60;
/// Quieter than this all the way through is nobody talking.
const SILENCE: f32 = 0.005;

pub enum Heard {
    /// The microphone is open.
    Listening,
    /// A finished recording, in one channel.
    Recording { samples: Vec<f32>, rate: u32 },
    /// It finished, but nobody said anything.
    Nothing,
    Failed(String),
}

/// The names of the microphones.
pub fn names() -> Vec<String> {
    let mut names: Vec<String> = available_inputs()
        .into_iter()
        .flatten()
        .filter_map(|input| device_name(&input.into_inner()))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Listens on a worker thread until `stop` is set, telling `heard` how it
/// goes. `name` is empty for the Windows default.
pub fn listen(name: String, stop: Arc<AtomicBool>, heard: impl Fn(Heard) + Send + 'static) {
    std::thread::spawn(move || {
        let result = record(&name, &stop, || heard(Heard::Listening));
        heard(result.unwrap_or_else(Heard::Failed));
    });
}

fn record(name: &str, stop: &AtomicBool, opened: impl FnOnce()) -> Result<Heard, String> {
    let builder = MicrophoneBuilder::new();
    let builder = if name.is_empty() {
        builder
            .default_device()
            .map_err(|e| format!("No microphone was found: {e}"))?
    } else {
        let input = available_inputs()
            .map_err(|e| format!("The microphones couldn't be listed: {e}"))?
            .into_iter()
            .find(|input| device_name(&input.clone().into_inner()).as_deref() == Some(name))
            .ok_or_else(|| format!("{name} isn't connected"))?;
        builder
            .device(input)
            .map_err(|e| format!("Couldn't use {name}: {e}"))?
    };
    let microphone = builder
        .default_config()
        .map_err(|e| format!("Couldn't use the microphone: {e}"))?
        .open_stream()
        .map_err(|e| format!("Couldn't open the microphone: {e}"))?;
    opened();
    let channels = microphone.channels().get() as usize;
    let rate = microphone.sample_rate().get();
    let samples: Vec<f32> = microphone
        .take(rate as usize * channels * LONGEST_SECS)
        .take_while(|_| !stop.load(Ordering::Relaxed))
        .collect();
    Ok(finish(&samples, channels, rate))
}

/// Mixes a recording down to one channel, and judges whether it's worth
/// sending.
fn finish(samples: &[f32], channels: usize, rate: u32) -> Heard {
    let mono: Vec<f32> = samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect();
    if mono.iter().all(|sample| sample.abs() < SILENCE) {
        return Heard::Nothing;
    }
    Heard::Recording { samples: mono, rate }
}

/// A recording as a WAV file, for the AI provider.
pub fn to_wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let bytes: Vec<u8> = samples
        .iter()
        .flat_map(|sample| ((sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).to_le_bytes())
        .collect();
    crate::audio::wav(&bytes, rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_becomes_a_mono_wav_that_decodes() {
        // Two seconds in stereo, with only the left side talking.
        let samples: Vec<f32> = (0..48_000)
            .flat_map(|i| [(i as f32 / 20.0).sin() * 0.5, 0.0])
            .collect();
        let Heard::Recording { samples, rate } = finish(&samples, 2, 24_000) else {
            panic!("it was heard as nothing");
        };
        let wav = to_wav(&samples, rate);
        let decoded = rodio::Decoder::new(std::io::Cursor::new(wav)).unwrap();
        assert_eq!(decoded.channels().get(), 1);
        assert_eq!(decoded.sample_rate().get(), 24_000);
        assert_eq!(decoded.count(), 48_000);
    }

    #[test]
    fn silence_is_nothing() {
        assert!(matches!(finish(&[0.001; 48_000], 2, 48_000), Heard::Nothing));
        assert!(matches!(finish(&[], 1, 48_000), Heard::Nothing));
    }

    #[test]
    fn a_microphone_that_is_not_there_is_said_so() {
        let result = record("No such microphone", &AtomicBool::new(true), || {});
        assert_eq!(result.err().unwrap(), "No such microphone isn't connected");
    }
}
