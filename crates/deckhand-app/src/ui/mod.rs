//! The window, and what it does with chat: a timer takes in what the worker
//! threads send, and speaks the next line when the last one is over.

mod dialogs;
mod form;
mod hotkey;
mod tabs;

use crate::audio::Audio;
use crate::clock::{file_stamp, now_secs};
use crate::microphone::{self, Heard};
use crate::session::Session;
use crate::settings::{self, ReadingMode, Secret, Settings, Transcriber, VoiceEngine};
use crate::sources::{self, SourceEvent, SourceName};
use crate::speech;
use crate::voice::{self, Speech, Voice};
use crate::whisper::{self, MODELS, Model};
use deckhand_core::{Message, Priority, SpokenLine, UsageTracker};
use deckhand_overlay::{DashboardCommand, OverlayServer};
use deckhand_providers::{
    ApiKey, BrainProvider, Completion, OpenAiCompatible, OpenAiConfig, Pricing, ProviderError,
    Purpose, TranscribeProvider, record_completion,
};
use deckhand_sounds::{SoundEvent, SoundPack};
use form::Form;
use quiet_list::{QuietList, Select};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use wxdragon::prelude::*;

const START: &str = "&Start stream";
const END: &str = "&End stream";
const TALK: &str = "Tal&k to Deckhand";
const FINISH_TALKING: &str = "Finish tal&king";
const TICK_MS: i32 = 50;
/// How long to leave a provider alone after a summary fails.
const RETRY_SUMMARY_SECS: u64 = 60;

const ID_PROVIDER: Id = 6001;
const ID_VOICE: Id = 6002;
const ID_MASTODON: Id = 6003;
const ID_EXIT: Id = 6004;
const ID_HOTKEY: Id = 6005;
const ID_SPEECH_TO_TEXT: Id = 6006;
const ID_START: Id = 6010;
const ID_CHECK_IN: Id = 6011;
const ID_STOP: Id = 6012;
const ID_TALK: Id = 6013;
const ID_TAB_FIRST: Id = 6020; // ..=6025

/// What the worker threads send.
enum Event {
    /// From one of a stream's sources, with the stream's number.
    Source(u64, SourceName, SourceEvent),
    /// A line's sound, with the line's number.
    Voice(u64, Result<Speech, String>),
    /// A summary or answer, with the stream's number and the messages it was
    /// a summary of.
    Brain(u64, Purpose, Vec<Message>, Result<Completion, ProviderError>),
    /// The global hotkey was pressed.
    TalkKey,
    /// From the microphone, with the question's number.
    Microphone(u64, Heard),
    /// What the streamer said, and how many minutes the provider charges for.
    Question(Result<String, String>, f64),
    /// How far through the speech model's download is, in percent.
    Downloaded(u32),
    DownloadOver(Result<(), String>),
}

/// What Deckhand's voice is doing.
enum Talking {
    Nothing,
    /// Waiting for a line's sound.
    Preparing(u64, SpokenLine),
    /// Playing it.
    Aloud,
    /// It couldn't be played, so it's only being shown, until then.
    Shown(Instant),
}

struct Widgets {
    frame: Frame,
    notebook: Notebook,
    status: StatusBar,
    main: tabs::MainTab,
    log: QuietList<usize>,
    mix: tabs::MixTab,
    focus_rules: Box<dyn Fn()>,
    devices: tabs::DevicesTab,
    usage: QuietList<usize>,
}

pub struct App {
    settings: RefCell<Settings>,
    /// Whether the settings have changed since they were saved.
    unsaved: Cell<bool>,
    session: RefCell<Session>,
    usage: RefCell<UsageTracker>,
    audio: RefCell<Audio>,
    overlay: Option<OverlayServer>,
    dashboard: Option<Receiver<DashboardCommand>>,
    send: Sender<Event>,
    receive: Receiver<Event>,
    voice: Sender<voice::Request>,
    talking: RefCell<Talking>,
    line_number: Cell<u64>,
    /// Set to stop the running stream's sources; `None` between streams.
    stream: RefCell<Option<Arc<AtomicBool>>>,
    stream_number: Cell<u64>,
    /// What each source is doing, in words.
    source_states: RefCell<[(SourceName, String); 2]>,
    /// Set to close the microphone; `None` while it isn't open.
    listening: RefCell<Option<Arc<AtomicBool>>>,
    question_number: Cell<u64>,
    /// Whether a speech model is being downloaded.
    downloading: Cell<bool>,
    has_key: Cell<bool>,
    /// Whether a summary is being written.
    summarising: Cell<bool>,
    no_summary_before: Cell<u64>,
    /// The last problem with the voice, so it's only announced once.
    voice_problem: RefCell<String>,
    ticks: Cell<u32>,
    timer: RefCell<Option<Timer<Frame>>>,
    w: Widgets,
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

fn with_app(work: impl FnOnce(&App)) {
    let app = APP.with(|slot| slot.borrow().clone());
    if let Some(app) = app {
        work(&app);
    }
}

fn log_folder() -> PathBuf {
    settings::folder().join("logs")
}

fn sounds_folder() -> PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("sounds")
}

fn sound_pack(name: &str) -> SoundPack {
    SoundPack::named(sounds_folder(), name)
}

/// The subtitles page, with the look chosen on the Mix tab.
fn subtitles_address(settings: &Settings, overlay: &OverlayServer) -> String {
    let edge = if settings.subtitles_at_top { "top" } else { "bottom" };
    format!("{}?size={}&{edge}=6", overlay.subtitles_url(), settings.subtitle_size)
}

impl App {
    /// Tells the streamer something, in the status bar and through their
    /// screen reader. Viewers don't hear it.
    fn notify(&self, text: &str) {
        self.w.status.set_status_text(text, 0);
        speech::announce(text, false);
    }

    fn problem(&self, text: &str) {
        self.sound(SoundEvent::Error);
        self.notify(text);
    }

    fn sound(&self, event: SoundEvent) {
        if let Some(path) = sound_pack(&self.settings.borrow().sound_pack).resolve(event) {
            self.audio.borrow().cue(&path);
        }
    }

    fn copy(&self, text: &str, what: &str) {
        if Clipboard::get().set_text(text) {
            self.notify(&format!("{what} copied"));
        } else {
            self.problem("Couldn't copy to the clipboard");
        }
    }

    /// Changes the settings, and has everything that uses them take them up.
    fn change(&self, change: impl FnOnce(&mut Settings)) {
        change(&mut self.settings.borrow_mut());
        self.unsaved.set(true);
        let settings = self.settings.borrow();
        self.session.borrow_mut().configure(&settings);
        self.audio
            .borrow_mut()
            .set_stream_volumes(settings.voice_volume, settings.cue_volume);
    }

    fn save_settings(&self) {
        if self.unsaved.replace(false)
            && let Err(error) = self.settings.borrow().save(&settings::folder())
        {
            self.problem(&error);
        }
    }

    /// Opens the chosen devices. Says how it went if asked to, and says what
    /// went wrong regardless.
    fn open_audio(&self, say: bool) {
        let settings = self.settings.borrow().clone();
        let (mut audio, said) = Audio::open(&settings.playback_device, &settings.stream_device);
        audio.set_stream_volumes(settings.voice_volume, settings.cue_volume);
        *self.audio.borrow_mut() = audio;
        let failed = said.iter().any(Result::is_err);
        let words: Vec<String> = said
            .into_iter()
            .map(|result| result.unwrap_or_else(|error| format!("{error}.")))
            .collect();
        if failed {
            self.problem(&words.join(" "));
        } else if say {
            self.notify(&words.join(" "));
        }
    }

    // The lists.

    fn show_chat(&self) {
        let rows = self.session.borrow().chat.clone();
        // Someone reading the newest message is kept on the newest; anyone
        // further up is left where they are.
        self.w.main.chat.update_labelled(rows, Select::Keep);
    }

    fn show_spoken(&self) {
        let rows = self.session.borrow().spoken.iter().cloned().enumerate().collect();
        self.w.log.update_labelled(rows, Select::Keep);
    }

    fn show_usage(&self) {
        let rows = self.usage.borrow().describe_lines().into_iter().enumerate().collect();
        self.w.usage.update_labelled(rows, Select::Keep);
    }

    fn show_sources(&self) {
        let rows = self
            .source_states
            .borrow()
            .iter()
            .map(|(name, state)| (name.label(), format!("{}: {state}", name.label())))
            .collect();
        self.w.main.sources.update_labelled(rows, Select::Keep);
    }

    fn show_subtitles_address(&self) {
        if let Some(overlay) = &self.overlay {
            let address = subtitles_address(&self.settings.borrow(), overlay);
            self.w.mix.subtitles_address.set_value(&address);
        }
    }

    /// Notes what a source is doing. Returns whether that's news.
    fn set_source(&self, name: SourceName, state: &str) -> bool {
        let changed = {
            let mut states = self.source_states.borrow_mut();
            let slot = states.iter_mut().find(|(source, _)| *source == name);
            slot.is_some_and(|(_, old)| {
                let changed = old != state;
                *old = state.to_string();
                changed
            })
        };
        if changed {
            self.show_sources();
        }
        changed
    }

    // Streams.

    fn start_or_end(&self) {
        if self.stream.borrow().is_some() {
            self.end_stream();
        } else {
            self.start_stream();
        }
    }

    fn start_stream(&self) {
        let link = self.w.main.link.get_value().trim().to_string();
        self.change(|settings| settings.youtube_link = link.clone());
        let server = self.settings.borrow().mastodon_server.clone();
        if link.is_empty() && server.is_empty() {
            self.w.main.link.set_focus();
            return self.problem(
                "Enter a YouTube live stream link, or add your Mastodon account from the \
                 File menu.",
            );
        }
        if !link.is_empty()
            && let Err(error) = deckhand_youtube::video_id_from(&link)
        {
            self.w.main.link.set_focus();
            return self.problem(&error.to_string());
        }
        let mastodon = if server.is_empty() {
            None
        } else {
            let Some(token) = Secret::MastodonToken.read() else {
                return self.problem(
                    "Mastodon has no access token saved. Add one with File, Mastodon account, \
                     or clear the server there.",
                );
            };
            match deckhand_mastodon::MastodonSource::new(&server, token) {
                Ok(source) => Some(source),
                Err(error) => return self.problem(&error.to_string()),
            }
        };

        // Anything still being said belongs to before the stream.
        self.silence();
        *self.session.borrow_mut() = Session::new(&self.settings.borrow(), now_secs());
        self.no_summary_before.set(0);
        self.show_chat();
        self.show_spoken();
        let number = self.stream_number.get() + 1;
        self.stream_number.set(number);
        let stop = Arc::new(AtomicBool::new(false));
        let sender = |name| {
            let send = self.send.clone();
            move |event| {
                let _ = send.send(Event::Source(number, name, event));
            }
        };
        let mut connecting = Vec::new();
        if !link.is_empty() {
            sources::youtube(link, stop.clone(), sender(SourceName::YouTube));
            connecting.push(SourceName::YouTube);
        }
        if let Some(source) = mastodon {
            sources::mastodon(source, stop.clone(), sender(SourceName::Mastodon));
            connecting.push(SourceName::Mastodon);
        }
        for name in &connecting {
            self.set_source(*name, "connecting");
        }
        *self.stream.borrow_mut() = Some(stop);
        self.w.main.start.set_label(END);
        self.sound(SoundEvent::Start);
        let names: Vec<&str> = connecting.iter().map(|name| name.label()).collect();
        self.notify(&format!("Stream started. Connecting to {}.", names.join(" and ")));
        if self.settings.borrow().reading_mode != ReadingMode::EveryMessage && !self.has_key.get()
        {
            self.notify(
                "There won't be any summaries without an API key. Add one with File, AI provider.",
            );
        }
    }

    fn end_stream(&self) {
        let Some(stop) = self.stream.borrow_mut().take() else {
            return self.notify("There's no stream running");
        };
        stop.store(true, Ordering::Relaxed);
        // Events already on their way are for a stream that's over.
        self.stream_number.set(self.stream_number.get() + 1);
        self.summarising.set(false);
        self.silence();
        self.set_source(SourceName::YouTube, "off");
        self.set_source(SourceName::Mastodon, "off");
        self.w.main.start.set_label(START);
        self.sound(SoundEvent::Stop);
        let log = std::mem::take(&mut self.session.borrow_mut().log);
        if !self.settings.borrow().save_log || log.is_empty() {
            return self.notify("Stream ended.");
        }
        let path = log_folder().join(format!("{}.txt", file_stamp()));
        let saved = std::fs::create_dir_all(log_folder())
            .and_then(|()| std::fs::write(&path, log.join("\r\n") + "\r\n"));
        match saved {
            Ok(()) => self.notify("Stream ended. The log is saved."),
            Err(error) => {
                self.problem(&format!("Stream ended, but the log couldn't be saved: {error}"));
            }
        }
    }

    fn source_event(&self, name: SourceName, event: SourceEvent) {
        let label = name.label();
        match event {
            SourceEvent::Up => {
                if self.set_source(name, "connected") {
                    self.notify(&format!("{label} connected"));
                }
            }
            SourceEvent::Trouble(why) => {
                self.session.borrow_mut().log(&format!("{label} connection trouble: {why}"));
                if self.set_source(name, "connection trouble, trying again") {
                    self.problem(&format!("{label} connection trouble, trying again: {why}"));
                }
            }
            SourceEvent::Stopped(why) if why.is_empty() => {
                self.set_source(name, "chat has ended");
                self.notify(&format!("{label} chat has ended"));
            }
            SourceEvent::Stopped(why) => {
                self.set_source(name, "off, after a problem");
                self.problem(&format!("{label} is off. {why}"));
            }
            SourceEvent::Message(message) => {
                self.session.borrow_mut().ingest(message, now_secs());
                self.show_chat();
            }
            SourceEvent::Deleted(id) => {
                if self.session.borrow_mut().delete(&id) {
                    self.show_chat();
                }
            }
        }
    }

    // Talking.

    /// Says a line of Deckhand's own as soon as it can.
    fn say(&self, text: String, priority: Priority) {
        let line = SpokenLine::bot(text, priority, now_secs());
        self.session.borrow_mut().queue.enqueue(line);
    }

    fn speak_text(&self) {
        let text = self.w.main.text.get_value().trim().to_string();
        self.w.main.text.set_focus();
        if text.is_empty() {
            return self.notify("Type what Deckhand should say first");
        }
        self.w.main.text.set_value("");
        self.say(text, Priority::Urgent);
    }

    /// Stops the voice and empties the queue. Returns how many lines were
    /// waiting.
    fn silence(&self) -> usize {
        *self.talking.borrow_mut() = Talking::Nothing;
        self.audio.borrow_mut().stop_talking();
        if let Some(overlay) = &self.overlay {
            overlay.clear();
        }
        self.session.borrow_mut().stop_talking()
    }

    fn stop_talking(&self) {
        if self.close_microphone() {
            // Its recording is for a question that's been called off.
            self.question_number.set(self.question_number.get() + 1);
            return self.notify("Stopped listening. Nothing was sent.");
        }
        let text = match self.silence() {
            0 => "Stopped".to_string(),
            1 => "Stopped. 1 waiting line cleared.".to_string(),
            count => format!("Stopped. {count} waiting lines cleared."),
        };
        self.notify(&text);
    }

    fn provider_config(&self) -> Option<OpenAiConfig> {
        let settings = self.settings.borrow();
        Some(OpenAiConfig {
            api_key: ApiKey::new(Secret::ProviderKey.read()?),
            base_url: settings.base_url.clone(),
            model: settings.model.clone(),
            transcription_model: settings.transcription_model.clone(),
            tts_model: settings.speech_model.clone(),
            tts_voice: settings.speech_voice.clone(),
            pricing: Pricing {
                input_cents_per_million: settings.input_cents_per_million,
                output_cents_per_million: settings.output_cents_per_million,
            },
            ..OpenAiConfig::default()
        })
    }

    /// Moves on to the next line once the last is over.
    fn keep_talking(&self) {
        // Not over the streamer.
        if self.listening.borrow().is_some() {
            return;
        }
        let over = match &*self.talking.borrow() {
            Talking::Nothing => false,
            Talking::Preparing(..) => return,
            Talking::Aloud if self.audio.borrow().is_talking() => return,
            Talking::Shown(until) if Instant::now() < *until => return,
            Talking::Aloud | Talking::Shown(_) => true,
        };
        if over {
            *self.talking.borrow_mut() = Talking::Nothing;
            self.session.borrow_mut().queue.finish_current();
            if let Some(overlay) = &self.overlay {
                overlay.clear();
            }
        }
        let Some(line) = self.session.borrow_mut().next_line(now_secs()) else {
            return;
        };
        self.show_spoken();
        let number = self.line_number.get() + 1;
        self.line_number.set(number);
        let text = line.text.clone();
        *self.talking.borrow_mut() = Talking::Preparing(number, line);
        let engine = self.settings.borrow().voice_engine;
        let voice = match engine {
            VoiceEngine::Windows => {
                let settings = self.settings.borrow();
                Voice::Windows {
                    name: settings.windows_voice.clone(),
                    rate: settings.windows_voice_rate,
                }
            }
            VoiceEngine::Provider => match self.provider_config() {
                Some(config) => Voice::Provider(config),
                None => {
                    let why = "The AI provider's voice needs an API key. Add one with File, \
                               AI provider, or choose a Windows voice with File, Voice.";
                    return self.speech_ready(number, Err(why.into()));
                }
            },
        };
        let _ = self.voice.send(voice::Request { id: number, text, voice });
    }

    /// A line's sound is ready, or couldn't be made. Either way the line is
    /// shown as subtitles.
    fn speech_ready(&self, number: u64, speech: Result<Speech, String>) {
        let line = match &*self.talking.borrow() {
            Talking::Preparing(id, line) if *id == number => line.clone(),
            // It was told to stop in the meantime.
            _ => return,
        };
        let played = speech.and_then(|speech| {
            if speech.billed_characters > 0 {
                self.usage.borrow_mut().record_tts(speech.billed_characters);
                self.show_usage();
            }
            self.audio.borrow_mut().say(&speech.sound)
        });
        if let Some(event) = SoundEvent::for_kind(line.kind) {
            self.sound(event);
        }
        if self.settings.borrow().subtitles
            && let Some(overlay) = &self.overlay
        {
            overlay.show_line(&line);
        }
        match played {
            Ok(()) => {
                *self.talking.borrow_mut() = Talking::Aloud;
                self.voice_problem.borrow_mut().clear();
            }
            Err(error) => {
                // Long enough to read: about 15 characters a second.
                let time = Duration::from_millis((line.text.chars().count() as u64 * 66).max(1000));
                *self.talking.borrow_mut() = Talking::Shown(Instant::now() + time);
                if self.voice_problem.replace(error.clone()) != error {
                    self.problem(&error);
                }
            }
        }
    }

    // Being talked to.

    fn whisper_model(&self) -> &'static Model {
        MODELS.get(self.settings.borrow().whisper_model).unwrap_or(&MODELS[0])
    }

    fn download_model(&self) {
        if self.downloading.replace(true) {
            return;
        }
        self.notify("Downloading the speech model");
        let model = self.whisper_model();
        let send = self.send.clone();
        std::thread::spawn(move || {
            let result = model.download(|percent| {
                let _ = send.send(Event::Downloaded(percent));
            });
            let _ = send.send(Event::DownloadOver(result));
        });
    }

    fn downloaded(&self, percent: u32) {
        let text = format!("Speech model {percent} percent downloaded");
        // Every percent would be too much to listen to.
        if percent % 25 == 0 && percent < 100 {
            self.notify(&text);
        } else {
            self.w.status.set_status_text(&text, 0);
        }
    }

    /// Opens the microphone, or closes it and sends what was said.
    fn talk(&self) {
        if self.listening.borrow().is_some() {
            self.close_microphone();
            return self.notify("Got it");
        }
        if !self.has_key.get() {
            return self
                .problem("Talking to Deckhand needs an API key. Add one with File, AI provider.");
        }
        if self.settings.borrow().transcriber == Transcriber::ThisPc {
            if !whisper::supported() {
                return self.problem(
                    "This PC's processor is too old for speech to text. Choose the AI provider \
                     with File, Speech to text.",
                );
            }
            if !self.whisper_model().is_downloaded() {
                return dialogs::offer_download(self);
            }
        }
        // Only the line being spoken is cut off. The rest waits.
        *self.talking.borrow_mut() = Talking::Nothing;
        self.audio.borrow_mut().stop_talking();
        self.session.borrow_mut().queue.interrupt_current();
        if let Some(overlay) = &self.overlay {
            overlay.clear();
        }
        let number = self.question_number.get() + 1;
        self.question_number.set(number);
        let stop = Arc::new(AtomicBool::new(false));
        *self.listening.borrow_mut() = Some(stop.clone());
        self.w.main.talk.set_label(FINISH_TALKING);
        let send = self.send.clone();
        microphone::listen(self.settings.borrow().microphone.clone(), stop, move |heard| {
            let _ = send.send(Event::Microphone(number, heard));
        });
    }

    /// Returns whether it was open.
    fn close_microphone(&self) -> bool {
        let Some(stop) = self.listening.borrow_mut().take() else {
            return false;
        };
        stop.store(true, Ordering::Relaxed);
        self.w.main.talk.set_label(TALK);
        true
    }

    fn heard(&self, number: u64, heard: Heard) {
        if number != self.question_number.get() {
            return;
        }
        if let Heard::Listening = heard {
            return self.notify("Listening");
        }
        // It may have stopped by itself.
        self.close_microphone();
        match heard {
            Heard::Listening => {}
            Heard::Nothing => self.problem(
                "Deckhand didn't hear anything. Check the microphone on the Devices tab.",
            ),
            Heard::Failed(error) => self.problem(&format!("{error}.")),
            Heard::Recording { samples, rate } => {
                let Some(config) = self.provider_config() else { return };
                let online = self.settings.borrow().transcriber == Transcriber::Provider;
                let model = self.whisper_model();
                let send = self.send.clone();
                std::thread::spawn(move || {
                    let (words, billed) = if online {
                        let wav = microphone::to_wav(&samples, rate);
                        let words = OpenAiCompatible::new(config).transcribe(&wav);
                        let minutes = samples.len() as f64 / f64::from(rate) / 60.0;
                        (words.map_err(|e| e.to_string()), minutes)
                    } else {
                        // Not kept loaded, so a game gets the memory back.
                        let words = model.load().and_then(|m| m.transcribe(&samples, rate));
                        (words, 0.0)
                    };
                    let _ = send.send(Event::Question(words, billed));
                });
            }
        }
    }

    /// The streamer's words are back, so they can be answered.
    fn question(&self, words: Result<String, String>, billed_minutes: f64) {
        let words = match words {
            Ok(words) => words,
            Err(error) => {
                return self.problem(&format!("Deckhand couldn't make out what you said: {error}."));
            }
        };
        if billed_minutes > 0.0 {
            self.usage.borrow_mut().record_transcription(billed_minutes);
            self.show_usage();
        }
        if words.is_empty() {
            return self.problem("Deckhand didn't catch any words.");
        }
        // Not read out, since they've only just said it.
        let line = format!("You asked: {words}");
        self.w.status.set_status_text(&line, 0);
        self.session.borrow_mut().log(&line);
        if let Some(config) = self.provider_config() {
            self.think(Purpose::Answer, Vec::new(), config, words);
        }
    }

    // Summaries and answers.

    fn think(
        &self,
        purpose: Purpose,
        batch: Vec<Message>,
        config: OpenAiConfig,
        question: String,
    ) {
        let send = self.send.clone();
        let stream = self.stream_number.get();
        let snark = self.settings.borrow().snark.into();
        let rules = self.session.borrow().rules.clone();
        let recent = self.session.borrow().recent().to_vec();
        std::thread::spawn(move || {
            let mut brain = OpenAiCompatible::new(config);
            let result = match purpose {
                Purpose::Summary => brain.summarise(&batch, snark, &rules),
                Purpose::Answer => brain.answer(&question, &recent, snark, &rules),
            };
            let _ = send.send(Event::Brain(stream, purpose, batch, result));
        });
    }

    /// Summarises what was missed, because the streamer asked or it's due.
    fn summarise(&self, asked: bool) {
        if self.summarising.get() {
            if asked {
                self.notify("Already checking in");
            }
            return;
        }
        if self.session.borrow().missed.pending_len() == 0 {
            if asked {
                self.notify("Nothing missed. Chat behaved itself.");
            }
            return;
        }
        let Some(config) = self.provider_config() else {
            if asked {
                self.problem(
                    "Checking in needs an API key. Add one with File, AI provider. \
                     What you missed is kept.",
                );
            }
            return;
        };
        let batch = self.session.borrow_mut().missed.take_batch(now_secs());
        if asked {
            self.notify("Checking in");
        }
        self.summarising.set(true);
        self.think(Purpose::Summary, batch, config, String::new());
    }

    fn ask(&self) {
        let question = self.w.main.text.get_value().trim().to_string();
        self.w.main.text.set_focus();
        if question.is_empty() {
            return self.notify("Type your question in Speak text first");
        }
        let Some(config) = self.provider_config() else {
            return self
                .problem("Asking Deckhand needs an API key. Add one with File, AI provider.");
        };
        self.w.main.text.set_value("");
        self.notify("Asking");
        self.think(Purpose::Answer, Vec::new(), config, question);
    }

    fn thought(
        &self,
        stream: u64,
        purpose: Purpose,
        batch: Vec<Message>,
        result: Result<Completion, ProviderError>,
    ) {
        // It costs the same whether or not the stream is still going.
        if let Ok(completion) = &result {
            record_completion(&mut self.usage.borrow_mut(), purpose, completion);
            self.show_usage();
        }
        if stream != self.stream_number.get() {
            return;
        }
        if purpose == Purpose::Summary {
            self.summarising.set(false);
        }
        match result {
            Ok(completion) => {
                if purpose == Purpose::Summary {
                    self.sound(SoundEvent::Summary);
                }
                self.say(completion.text, Priority::High);
            }
            Err(error) if purpose == Purpose::Summary => {
                self.session.borrow_mut().missed.restore_batch(batch);
                self.no_summary_before.set(now_secs() + RETRY_SUMMARY_SECS);
                self.problem(&format!("The summary failed: {error}. What you missed is kept."));
            }
            Err(error) => self.problem(&format!("Asking Deckhand failed: {error}.")),
        }
    }

    // The window.

    fn tick(&self) {
        while let Ok(event) = self.receive.try_recv() {
            match event {
                Event::Source(stream, name, event) => {
                    if stream == self.stream_number.get() {
                        self.source_event(name, event);
                    }
                }
                Event::Voice(number, speech) => self.speech_ready(number, speech),
                Event::Brain(stream, purpose, batch, result) => {
                    self.thought(stream, purpose, batch, result);
                }
                Event::TalkKey => self.talk(),
                Event::Microphone(number, heard) => self.heard(number, heard),
                Event::Question(words, minutes) => self.question(words, minutes),
                Event::Downloaded(percent) => self.downloaded(percent),
                Event::DownloadOver(result) => {
                    self.downloading.set(false);
                    match result {
                        Ok(()) => self.notify("The speech model is ready"),
                        Err(error) => self.problem(&error),
                    }
                }
            }
        }
        while let Some(command) = self.dashboard.as_ref().and_then(|d| d.try_recv().ok()) {
            match command {
                DashboardCommand::StopTalking => self.stop_talking(),
                DashboardCommand::CheckIn => self.summarise(true),
                DashboardCommand::Talk => self.talk(),
                DashboardCommand::EndStream => self.end_stream(),
            }
        }
        let now = now_secs();
        if self.stream.borrow().is_some()
            && self.has_key.get()
            && now >= self.no_summary_before.get()
            && self.session.borrow().summary_due(now)
        {
            self.summarise(false);
        }
        self.keep_talking();
        // Every couple of seconds, rather than for each step of a slider.
        let ticks = self.ticks.get().wrapping_add(1);
        self.ticks.set(ticks);
        if ticks % 40 == 0 {
            self.save_settings();
        }
    }

    fn select_tab(&self, tab: usize) {
        self.w.notebook.set_selection(tab);
        match tab {
            0 => self.w.main.chat.set_focus(),
            1 => self.w.log.set_focus(),
            2 => self.w.mix.voice.set_focus(),
            3 => (self.w.focus_rules)(),
            4 => self.w.devices.playback.set_focus(),
            _ => self.w.usage.set_focus(),
        }
    }

    fn command(&self, id: Id) {
        match id {
            ID_PROVIDER => dialogs::provider(self),
            ID_VOICE => dialogs::voice(self),
            ID_MASTODON => dialogs::mastodon(self),
            ID_SPEECH_TO_TEXT => dialogs::speech_to_text(self),
            ID_HOTKEY => hotkey::edit(self),
            ID_TALK => self.talk(),
            ID_EXIT => {
                self.w.frame.close(false);
            }
            ID_START => self.start_or_end(),
            ID_CHECK_IN => self.summarise(true),
            ID_STOP => self.stop_talking(),
            _ => {
                if let Ok(tab @ 0..6) = usize::try_from(id - ID_TAB_FIRST) {
                    self.select_tab(tab);
                }
            }
        }
    }
}

fn menu_bar() -> MenuBar {
    let file = Menu::builder()
        .append_item(ID_PROVIDER, "&AI provider...", "")
        .append_item(ID_VOICE, "&Voice...", "")
        .append_item(ID_SPEECH_TO_TEXT, "&Speech to text...", "")
        .append_item(ID_MASTODON, "&Mastodon account...", "")
        .append_item(ID_HOTKEY, "&Global hotkey...", "")
        .append_separator()
        .append_item(ID_EXIT, "E&xit\tAlt+F4", "")
        .build();
    let deckhand = Menu::builder()
        .append_item(ID_START, "&Start or end stream\tCtrl+E", "")
        .append_item(ID_TALK, "Tal&k to Deckhand\tCtrl+T", "")
        .append_item(ID_CHECK_IN, "&Check in\tCtrl+K", "")
        .append_item(ID_STOP, "S&top talking\tCtrl+.", "")
        .build();
    let mut view = Menu::builder();
    for (index, name) in tabs::NAMES.iter().enumerate() {
        let label = format!("&{name}\tCtrl+{}", index + 1);
        view = view.append_item(ID_TAB_FIRST + index as Id, &label, "");
    }
    MenuBar::builder()
        .append(file, "&File")
        .append(deckhand, "&Deckhand")
        .append(view.build(), "&View")
        .build()
}

pub fn build() {
    let (settings, settings_notice) = Settings::load(&settings::folder());
    let overlay = OverlayServer::start(("127.0.0.1", settings.overlay_port));
    let overlay_problem = overlay.as_ref().err().map(|error| {
        format!(
            "Subtitles and the dashboard are off, because port {} couldn't be used: {error} \
             Choose another on the Mix tab, then start Deckhand again.",
            settings.overlay_port
        )
    });
    let overlay = overlay.ok();

    let frame = Frame::builder()
        .with_title("Galactic Deckhand")
        .with_size(Size::new(900, 900))
        .build();
    let root = Panel::builder(&frame).build();
    let notebook = Notebook::builder(&root).build();
    let forms = tabs::NAMES.map(|name| {
        let form = Form::new(&notebook);
        notebook.add_page(&form.panel, name, false, None);
        form
    });
    let main = tabs::main(&forms[0], &settings);
    let log = tabs::log(&forms[1], &settings);
    let mix = tabs::mix(&forms[2], &settings, overlay.as_ref());
    let focus_rules = tabs::rules(&forms[3], &settings);
    let devices = tabs::devices(&forms[4], &settings);
    let usage = tabs::usage(&forms[5], &settings);
    notebook.set_selection(0);
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    sizer.add(&notebook, 1, SizerFlag::Expand, 0);
    root.set_sizer(sizer, true);
    let status = frame.create_status_bar(1, 0, ID_ANY as Id, "statusBar");
    frame.set_menu_bar(menu_bar());
    speech::install(frame.get_handle());

    let (send, receive) = channel();
    let voice_done = send.clone();
    let voice = voice::start(move |number, speech| {
        let _ = voice_done.send(Event::Voice(number, speech));
    });
    let app = Rc::new(App {
        session: RefCell::new(Session::new(&settings, now_secs())),
        // The devices are opened below, once problems can be announced.
        audio: RefCell::new(Audio::none()),
        settings: RefCell::new(settings),
        unsaved: Cell::new(false),
        usage: RefCell::new(UsageTracker::new()),
        dashboard: overlay.as_ref().and_then(OverlayServer::commands),
        overlay,
        send,
        receive,
        voice,
        talking: RefCell::new(Talking::Nothing),
        line_number: Cell::new(0),
        stream: RefCell::new(None),
        stream_number: Cell::new(0),
        source_states: RefCell::new([
            (SourceName::YouTube, "off".into()),
            (SourceName::Mastodon, "off".into()),
        ]),
        listening: RefCell::new(None),
        question_number: Cell::new(0),
        downloading: Cell::new(false),
        has_key: Cell::new(Secret::ProviderKey.read().is_some()),
        summarising: Cell::new(false),
        no_summary_before: Cell::new(0),
        voice_problem: RefCell::new(String::new()),
        ticks: Cell::new(0),
        timer: RefCell::new(None),
        w: Widgets { frame, notebook, status, main, log, mix, focus_rules, devices, usage },
    });
    APP.with(|slot| *slot.borrow_mut() = Some(app.clone()));
    app.show_sources();
    app.show_usage();

    // `call_after` lets the menu finish closing before a dialog opens.
    frame.on_menu_selected(|event| {
        let id = event.get_id();
        wxdragon::call_after(Box::new(move || with_app(|app| app.command(id))));
    });
    frame.on_close(|event| {
        with_app(|app| {
            if let Some(timer) = app.timer.borrow_mut().take() {
                timer.stop();
            }
            app.close_microphone();
            hotkey::unregister();
            if app.stream.borrow().is_some() {
                app.end_stream();
            }
            let link = app.w.main.link.get_value().trim().to_string();
            app.change(|settings| settings.youtube_link = link);
            app.save_settings();
        });
        APP.with(|slot| *slot.borrow_mut() = None);
        event.skip(true);
    });
    let timer = Timer::new(&frame);
    timer.on_tick(|_| with_app(App::tick));
    timer.start(TICK_MS, false);
    *app.timer.borrow_mut() = Some(timer);

    frame.show(true);
    frame.centre();
    app.w.main.link.set_focus();
    app.open_audio(false);
    hotkey::register(&app);
    for notice in [settings_notice, overlay_problem].into_iter().flatten() {
        app.notify(&notice);
    }
}
