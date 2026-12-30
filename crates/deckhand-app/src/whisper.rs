//! Speech to text on this PC, with Whisper: free, no key, and nothing leaves
//! the computer. The model is downloaded when the user asks for it.

use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

/// The sample rate Whisper takes.
const RATE: u32 = 16_000;
/// Whisper gives nothing for less than a second of sound.
const SHORTEST: usize = RATE as usize * 11 / 10;
/// Whisper works on 30 seconds at a time, which it divides into this many
/// steps, 50 to a second.
const STEPS: usize = 1500;
const STEP: usize = RATE as usize / 50;
/// Leaves most of the processor for the stream.
const THREADS: usize = 4;

pub struct Model {
    file: &'static str,
    /// What the user is offered.
    pub label: &'static str,
    pub megabytes: u32,
    bytes: u64,
    sha256: &'static str,
}

/// In the order they're offered. Settings hold the position.
pub const MODELS: [Model; 2] = [
    Model {
        file: "ggml-small.en-q5_1.bin",
        label: "More accurate, a 190 megabyte download",
        megabytes: 190,
        bytes: 190_098_681,
        sha256: "bfdff4894dcb76bbf647d56263ea2a96645423f1669176f4844a1bf8e478ad30",
    },
    Model {
        file: "ggml-base.en-q5_1.bin",
        label: "Faster, a 60 megabyte download",
        megabytes: 60,
        bytes: 59_721_011,
        sha256: "4baf70dd0d7c4247ba2b81fafd9c01005ac77c2f9ef064e00dcf195d0e2fdd2f",
    },
];

/// One exact version of the models, so the checksums always match.
const SOURCE: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/\
                      5359861c739e955e79d9a303bcbc70fb988958b1";

/// Local rather than roaming, as the models are large.
fn folder() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_default()
        .join("Galactic Deckhand")
        .join("models")
}

/// Whether this processor can run Whisper as it's built; see
/// `.cargo/config.toml`.
pub fn supported() -> bool {
    is_x86_feature_detected!("avx2")
        && is_x86_feature_detected!("fma")
        && is_x86_feature_detected!("f16c")
        && is_x86_feature_detected!("bmi2")
}

impl Model {
    fn path(&self) -> PathBuf {
        folder().join(self.file)
    }

    pub fn is_downloaded(&self) -> bool {
        std::fs::metadata(self.path()).is_ok_and(|file| file.len() == self.bytes)
    }

    /// Downloads the model, telling `progress` each new percentage. It's only
    /// kept if it's exactly the file expected.
    pub fn download(&self, progress: impl FnMut(u32)) -> Result<(), String> {
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .tls_config(tls)
            .build()
            .new_agent();
        let response = agent
            .get(format!("{SOURCE}/{}", self.file))
            .call()
            .map_err(|e| format!("Couldn't reach Hugging Face: {e}"))?;
        self.keep(response.into_body().into_reader(), &self.path(), progress)
    }

    fn keep(
        &self,
        mut from: impl Read,
        to: &Path,
        mut progress: impl FnMut(u32),
    ) -> Result<(), String> {
        let unfinished = to.with_extension("part");
        let disk = |e: std::io::Error| format!("Couldn't save the download: {e}");
        std::fs::create_dir_all(to.parent().unwrap_or(Path::new("."))).map_err(disk)?;
        let mut file = std::fs::File::create(&unfinished).map_err(disk)?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0u8; 256 * 1024];
        let (mut done, mut told) = (0u64, 0);
        loop {
            let read = from
                .read(&mut buffer)
                .map_err(|e| format!("The download was interrupted: {e}"))?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read]).map_err(disk)?;
            hash.update(&buffer[..read]);
            done += read as u64;
            let percent = (done * 100 / self.bytes).min(100) as u32;
            if percent > told {
                told = percent;
                progress(percent);
            }
        }
        drop(file);
        let found: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        if found != self.sha256 {
            let _ = std::fs::remove_file(&unfinished);
            return Err("The download was damaged, so it wasn't kept. Try again.".into());
        }
        std::fs::rename(&unfinished, to).map_err(disk)
    }

    /// Loads the model, which takes a moment.
    pub fn load(&self) -> Result<Loaded, String> {
        whisper_rs::install_logging_hooks();
        WhisperContext::new_with_params(self.path(), WhisperContextParameters::default())
            .map(Loaded)
            .map_err(|e| format!("The speech model couldn't be loaded: {e}"))
    }
}

pub struct Loaded(WhisperContext);

impl Loaded {
    /// The words in a one channel recording. Empty if there weren't any.
    pub fn transcribe(&self, samples: &[f32], rate: u32) -> Result<String, String> {
        let failed = |e| format!("The speech model failed: {e}");
        let mut sound = resample(samples, rate);
        if sound.len() < SHORTEST {
            sound.resize(SHORTEST, 0.0);
        }
        let mut how = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        how.set_n_threads(cores.min(THREADS) as i32);
        how.set_language(Some("en"));
        how.set_no_timestamps(true);
        how.set_suppress_nst(true);
        // Only as much of the 30 seconds as was said, and a little over, or a
        // short question would take as long as a long one.
        how.set_audio_ctx((sound.len() / STEP + 128).min(STEPS) as i32);
        how.set_print_progress(false);
        how.set_print_realtime(false);
        how.set_print_special(false);
        how.set_print_timestamps(false);
        let mut state = self.0.create_state().map_err(failed)?;
        state.full(how, &sound).map_err(failed)?;
        let mut words = String::new();
        for index in 0..state.full_n_segments() {
            if let Some(segment) = state.get_segment(index) {
                words.push_str(&segment.to_str_lossy().map_err(failed)?);
            }
        }
        Ok(only_words(&words).to_string())
    }
}

/// Whisper describes sound without words, such as "[BLANK_AUDIO]" or
/// "(wind blowing)", and hears silence and hiss as "you". None of those is
/// something to ask.
fn only_words(text: &str) -> &str {
    let text = text.trim();
    let described = (text.starts_with('[') && text.ends_with(']'))
        || (text.starts_with('(') && text.ends_with(')'));
    if described || text.eq_ignore_ascii_case("you") { "" } else { text }
}

/// Each new sample is the average of the ones it covers, which is plenty for
/// speech.
fn resample(samples: &[f32], rate: u32) -> Vec<f32> {
    let step = f64::from(rate) / f64::from(RATE);
    let length = (samples.len() as f64 / step) as usize;
    (0..length)
        .map(|index| {
            let start = (index as f64 * step) as usize;
            let end = (((index + 1) as f64 * step) as usize).clamp(start + 1, samples.len());
            let covered = &samples[start..end];
            covered.iter().sum::<f32>() / covered.len() as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampling_keeps_the_length_and_the_sound() {
        for rate in [8_000u32, 16_000, 44_100, 48_000] {
            // A second of a 200 Hz tone.
            let tone: Vec<f32> = (0..rate)
                .map(|i| (i as f32 * 200.0 * std::f32::consts::TAU / rate as f32).sin())
                .collect();
            let sound = resample(&tone, rate);
            assert!(sound.len().abs_diff(RATE as usize) <= 1, "{rate}: {}", sound.len());
            let crossings = sound.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
            assert!(crossings.abs_diff(200) <= 1, "{rate}: {crossings}");
        }
        assert!(resample(&[], 48_000).is_empty());
    }

    #[test]
    fn descriptions_of_sound_are_not_words() {
        assert_eq!(only_words(" [BLANK_AUDIO] "), "");
        assert_eq!(only_words("(wind blowing)"), "");
        assert_eq!(only_words(" you"), "");
        assert_eq!(only_words(" What did I miss? "), "What did I miss?");
    }

    #[test]
    fn a_download_is_only_kept_if_it_is_the_right_file() {
        let folder = std::env::temp_dir().join(format!("deckhand-model-{}", std::process::id()));
        let to = folder.join("model.bin");
        let model = Model {
            file: "model.bin",
            label: "",
            megabytes: 0,
            bytes: 5,
            // "hello"
            sha256: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        };
        let error = model.keep(&b"jello"[..], &to, |_| {}).unwrap_err();
        assert!(error.contains("damaged"));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        let mut told = Vec::new();
        model.keep(&b"hello"[..], &to, |percent| told.push(percent)).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"hello");
        assert_eq!(told, [100]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// Prints how long each model takes, for those that are downloaded.
    #[test]
    #[ignore = "needs a downloaded model"]
    fn downloaded_models_understand_a_question() {
        use rodio::Source;
        let recording = std::env::var("DECKHAND_TEST_WAV").expect("a recording of the question");
        let file = std::fs::File::open(recording).unwrap();
        let decoded = rodio::Decoder::try_from(file).unwrap();
        assert_eq!(decoded.channels().get(), 1);
        let rate = decoded.sample_rate().get();
        let samples: Vec<f32> = decoded.collect();
        println!("{:.1} seconds of speech", samples.len() as f32 / rate as f32);
        for model in MODELS.iter().filter(|model| model.is_downloaded()) {
            let start = std::time::Instant::now();
            let loaded = model.load().unwrap();
            let words = loaded.transcribe(&samples, rate).unwrap();
            println!("{}: {:?}: {words}", model.file, start.elapsed());
            assert!(words.to_lowercase().contains("miss"), "{words}");
            // Quiet hiss, as from a microphone nobody is talking into.
            let mut noise = 1u32;
            let hiss: Vec<f32> = (0..48_000 * 3)
                .map(|_| {
                    noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (noise as f32 / u32::MAX as f32 - 0.5) * 0.02
                })
                .collect();
            assert_eq!(loaded.transcribe(&hiss, 48_000).unwrap(), "");
            assert_eq!(loaded.transcribe(&vec![0.0; 48_000], 48_000).unwrap(), "");
        }
    }
}
