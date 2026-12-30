//! Deckhand's voice. Each line is turned into a sound file in memory on a
//! worker thread, by a voice installed in Windows or by the AI provider, so
//! that it can be played on any device.

use deckhand_providers::{OpenAiCompatible, OpenAiConfig, TtsProvider};
use std::sync::mpsc::{Sender, channel};
use windows::Win32::Media::Audio::WAVEFORMATEX;
use windows::Win32::Media::Speech::{
    ISpObjectToken, ISpObjectTokenCategory, ISpStream, ISpVoice, SPF_IS_NOT_XML,
    SpObjectTokenCategory, SpStream, SpVoice,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    STREAM_SEEK_END, STREAM_SEEK_SET,
};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{GUID, PCWSTR, Result};

const VOICE_CATEGORIES: [&str; 2] = [
    r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Speech\Voices",
    r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Speech_OneCore\Voices",
];

/// SAPI's name for sound described by a `WAVEFORMATEX`.
const FORMAT_WAVE: GUID = GUID::from_u128(0xc31adbae_527f_4ff5_a230_f62bb61ff70c);
const SAMPLE_RATE: u32 = 44_100;

pub enum Voice {
    Windows { name: String, rate: i32 },
    Provider(OpenAiConfig),
}

pub struct Request {
    pub id: u64,
    pub text: String,
    pub voice: Voice,
}

pub struct Speech {
    pub sound: Vec<u8>,
    /// Characters the provider charges for; none for a Windows voice.
    pub billed_characters: u64,
}

/// Starts the worker. It answers each request, in order, through `done`.
pub fn start(
    done: impl Fn(u64, std::result::Result<Speech, String>) + Send + 'static,
) -> Sender<Request> {
    let (requests, incoming) = channel::<Request>();
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // Kept between lines: finding a voice means listing them all, which is
        // slow for someone with hundreds.
        let mut loaded: Option<(String, ISpVoice)> = None;
        for request in incoming {
            let speech = match request.voice {
                Voice::Windows { name, rate } => windows_voice(&mut loaded, name)
                    .and_then(|voice| speak_with_windows(voice, rate, &request.text))
                    .map(|sound| Speech { sound, billed_characters: 0 })
                    .map_err(|e| format!("The Windows voice failed: {}", e.message())),
                Voice::Provider(config) => OpenAiCompatible::new(config)
                    .synthesise(&request.text)
                    .map(|audio| Speech {
                        sound: audio.bytes,
                        billed_characters: audio.characters,
                    })
                    .map_err(|e| format!("The AI provider's voice failed: {e}")),
            };
            done(request.id, speech);
        }
    });
    requests
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn voice_tokens() -> Vec<(String, ISpObjectToken)> {
    let mut found: Vec<(String, ISpObjectToken)> = Vec::new();
    for category_id in VOICE_CATEGORIES {
        unsafe {
            let Ok(category) = CoCreateInstance::<_, ISpObjectTokenCategory>(
                &SpObjectTokenCategory,
                None,
                CLSCTX_ALL,
            ) else {
                continue;
            };
            let id = wide(category_id);
            if category.SetId(PCWSTR(id.as_ptr()), false).is_err() {
                continue;
            }
            let Ok(tokens) = category.EnumTokens(PCWSTR::null(), PCWSTR::null()) else {
                continue;
            };
            let mut count = 0u32;
            let _ = tokens.GetCount(&mut count);
            for index in 0..count {
                let Ok(token) = tokens.Item(index) else {
                    continue;
                };
                // The default value of a voice token is its display name.
                if let Ok(description) = token.GetStringValue(PCWSTR::null()) {
                    let name = description.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(description.as_ptr() as *const _));
                    if !found.iter().any(|(existing, _)| *existing == name) {
                        found.push((name, token));
                    }
                }
            }
        }
    }
    found
}

/// The names of the voices installed in Windows.
pub fn windows_voices() -> Vec<String> {
    voice_tokens().into_iter().map(|(name, _)| name).collect()
}

/// The installed voice called `name` (empty for the default), loading it
/// unless it's the one loaded already. A voice that's gone is the default.
fn windows_voice(loaded: &mut Option<(String, ISpVoice)>, name: String) -> Result<&ISpVoice> {
    if loaded.as_ref().is_none_or(|(current, _)| *current != name) {
        let voice: ISpVoice = unsafe { CoCreateInstance(&SpVoice, None, CLSCTX_ALL)? };
        if !name.is_empty()
            && let Some((_, token)) = voice_tokens().into_iter().find(|(found, _)| *found == name)
        {
            unsafe { voice.SetVoice(&token)? };
        }
        *loaded = Some((name, voice));
    }
    Ok(&loaded.as_ref().expect("just loaded").1)
}

/// Speaks into memory and returns a WAV file.
fn speak_with_windows(voice: &ISpVoice, rate: i32, text: &str) -> Result<Vec<u8>> {
    unsafe {
        voice.SetRate(rate.clamp(-10, 10))?;
        let memory = SHCreateMemStream(None).ok_or_else(windows::core::Error::from_thread)?;
        let format = WAVEFORMATEX {
            wFormatTag: 1,
            nChannels: 1,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let stream: ISpStream = CoCreateInstance(&SpStream, None, CLSCTX_ALL)?;
        stream.SetBaseStream(&memory, &FORMAT_WAVE, &format)?;
        voice.SetOutput(&stream, true)?;
        let text = wide(text);
        // Not asynchronous, so it returns once the whole line is in memory.
        voice.Speak(PCWSTR(text.as_ptr()), SPF_IS_NOT_XML.0 as u32, None)?;

        let mut length = 0u64;
        memory.Seek(0, STREAM_SEEK_END, Some(&mut length))?;
        memory.Seek(0, STREAM_SEEK_SET, None)?;
        let mut samples = vec![0u8; length as usize];
        let mut read = 0u32;
        memory
            .Read(samples.as_mut_ptr().cast(), length as u32, Some(&mut read))
            .ok()?;
        samples.truncate(read as usize);
        Ok(wav(&samples))
    }
}

/// Puts a WAV header on 16-bit mono samples.
fn wav(samples: &[u8]) -> Vec<u8> {
    let size = samples.len() as u32;
    let mut file = Vec::with_capacity(44 + samples.len());
    file.extend(b"RIFF");
    file.extend((36 + size).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16u32.to_le_bytes());
    file.extend(1u16.to_le_bytes());
    file.extend(1u16.to_le_bytes());
    file.extend(SAMPLE_RATE.to_le_bytes());
    file.extend((SAMPLE_RATE * 2).to_le_bytes());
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
    use rodio::{Decoder, Source};
    use std::io::Cursor;

    #[test]
    fn windows_voices_make_sound_that_plays() {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        // The default and one more. All of them could be hundreds.
        let other = windows_voices()
            .into_iter()
            .find(|name| name.starts_with("Microsoft "))
            .expect("a voice that comes with Windows");
        let mut loaded = None;
        for name in [String::new(), other] {
            let voice = windows_voice(&mut loaded, name.clone()).unwrap();
            for text in ["Deckhand & friends <3", "And again"] {
                let sound = speak_with_windows(voice, 0, text).unwrap();
                let decoded = Decoder::new(Cursor::new(sound)).unwrap();
                assert_eq!(decoded.sample_rate().get(), SAMPLE_RATE);
                let loudest = decoded.map(f32::abs).fold(0.0, f32::max);
                assert!(loudest > 0.01, "{name:?} was silent");
            }
        }
    }
}
