//! The window, and what it does with chat: a timer takes in what the worker
//! threads send, and speaks the next line when the last one is over.

mod dialogs;
mod form;
mod hotkey;
mod updates;
mod tabs;

use crate::audio::Audio;
use crate::clock::{file_stamp, now_secs};
use crate::microphone::{self, Heard};
use crate::session::Session;
use crate::settings::{self, Brain, ReadingMode, Secret, Settings, Transcriber, VoiceEngine};
use crate::sources::{Source, SourceEvent, SourceName};
use crate::speech;
use crate::voice::{self, Speech, Voice};
use crate::whisper::{self, MODELS, Model};
use deckhand_core::{Message, Persona, Priority, SpokenLine, UsageTracker};
use deckhand_mastodon::sign_in::{Account, NotSignedIn, SignIn};
use deckhand_overlay::{Access, DashboardCommand, OverlayServer};
use deckhand_providers::{
    ApiKey, BrainProvider, Completion, OpenAiCompatible, OpenAiConfig, Pricing, ProviderError,
    Purpose, TranscribeProvider, record_completion,
};
use deckhand_providers::services::{
    self, ElevenLabs, GoogleVoice, Offer, OpenAiVoice, Polly, cloudflare_address,
};
use deckhand_sounds::{SoundEvent, SoundPack};
use form::Form;
use quiet_list::{QuietList, Select};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use ship_shape::ui::CheckTrigger;
use std::time::{Duration, Instant};
use wxdragon::prelude::*;

const START: &str = "&Start reading chat";
const END: &str = "&Stop reading chat";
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
const ID_ACCOUNTS: Id = 6007;
const ID_PERSONALITY: Id = 6008;
/// In characters. It has to fit on a button.
const LONGEST_NAME: usize = 40;
const ID_START: Id = 6010;
const ID_CHECK_IN: Id = 6011;
const ID_STOP: Id = 6012;
const ID_TALK: Id = 6013;
const ID_TAB_FIRST: Id = 6020; // ..=6025
const ID_CHECK_UPDATES: Id = 6030;
const ID_UPDATES_AT_START: Id = 6031;
const ID_ABOUT: Id = 6032;

const OPENAI: &str = "https://api.openai.com/v1";
const ADD_KEY: &str = "Add it with File, Accounts and keys.";

/// A service's voices or models, or what went wrong getting them.
type Offers = Result<Vec<Offer>, String>;
type OffersTaker = Box<dyn FnOnce(&App, Offers)>;

/// What the worker threads send.
enum Event {
    /// From a source, with the number it was started with.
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
    /// The page to sign in to Mastodon on, with the sign-in's number.
    MastodonPage(u64, String),
    MastodonSignedIn(u64, Result<Account, NotSignedIn>),
    /// Whether Mastodon was told about signing out.
    MastodonSignedOut(bool),
    /// What `App::ask_for` asked for, with its number.
    Offers(u64, Offers),
}

/// What Deckhand's voice is doing.
enum Talking {
    Nothing,
    /// Waiting for a line's sound.
    Preparing(u64, SpokenLine),
    /// Playing it.
    Aloud,
    /// The screen reader has it, or it couldn't be played and is only being
    /// shown. Either way, until then.
    Shown(Instant),
}

/// A source that's being read.
struct Reading {
    name: SourceName,
    /// So that nothing late from an earlier start is taken for this one's.
    number: u64,
    stop: Arc<AtomicBool>,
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
    /// The sources being read; `None` when chat isn't.
    stream: RefCell<Option<Vec<Reading>>>,
    last_reading: Cell<u64>,
    stream_number: Cell<u64>,
    /// What each source is doing, in words.
    /// `None` for one that isn't doing anything.
    source_states: RefCell<[(SourceName, Option<&'static str>); 3]>,
    /// Set to close the microphone; `None` while it isn't open.
    listening: RefCell<Option<Arc<AtomicBool>>>,
    question_number: Cell<u64>,
    /// Set to call off the Mastodon sign-in the browser is open for.
    signing_in: RefCell<Option<Arc<AtomicBool>>>,
    sign_in_number: Cell<u64>,
    /// Whether a speech model is being downloaded.
    downloading: Cell<bool>,
    /// The open dialog's questions to services that aren't answered yet.
    asked: RefCell<HashMap<u64, OffersTaker>>,
    last_asked: Cell<u64>,
    /// Whether summaries and answers have what they need.
    can_think: Cell<bool>,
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

    /// What the streamer calls the bot.
    fn name(&self) -> String {
        self.settings.borrow().name.clone()
    }

    /// Puts the bot's name wherever it's shown.
    fn use_name(&self) {
        let name = self.name();
        // An ampersand in a label marks the next letter as its key.
        let shown = name.replace('&', "&&");
        let main = &self.w.main;
        // Screen readers would read out both ampersands, so they're told the
        // name as it is.
        main.ask.set_label(&format!("&Ask {shown}"));
        crate::acc::name(&main.ask, &format!("Ask {name}"));
        if self.listening.borrow().is_none() {
            main.talk.set_label(&format!("Tal&k to {shown}"));
            crate::acc::name(&main.talk, &format!("Talk to {name}"));
        }
        main.panel.layout();
        if let Some(item) = self.w.frame.get_menu_bar().and_then(|bar| bar.find_item(ID_TALK)) {
            item.set_label(&format!("Tal&k to {shown}\tCtrl+T"));
        }
        if let Some(overlay) = &self.overlay {
            overlay.set_name(&name);
        }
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
        let states = *self.source_states.borrow();
        let rows = states
            .into_iter()
            .map(|(name, state)| {
                let state = state.unwrap_or_else(|| self.idle_state(name));
                (name.label(), format!("{}: {state}", name.label()))
            })
            .collect();
        self.w.main.sources.update_labelled(rows, Select::Keep);
    }

    /// What a source that isn't doing anything is waiting for.
    fn idle_state(&self, name: SourceName) -> &'static str {
        if !self.is_set_up(name) {
            match name {
                SourceName::YouTube => "no link entered",
                SourceName::AudioPub => "no username entered",
                SourceName::Mastodon => "not signed in",
            }
        } else if self.stream.borrow().is_some() || !self.is_on(name) {
            "off"
        } else {
            "ready"
        }
    }

    /// Makes and saves a new sign-in code, which signs every phone out.
    fn change_dashboard_code(&self) -> Option<Access> {
        let made = Access::new()
            .map_err(|e| format!("Couldn't make a new code: {e}"))
            .and_then(|access| {
                Secret::DashboardAccess.store(&access.to_secret()).map(|()| access)
            });
        match made {
            Ok(access) => {
                if let Some(overlay) = &self.overlay {
                    overlay.set_access(access.clone());
                }
                Some(access)
            }
            Err(error) => {
                self.problem(&error);
                None
            }
        }
    }

    fn show_subtitles_address(&self) {
        if let Some(overlay) = &self.overlay {
            let address = subtitles_address(&self.settings.borrow(), overlay);
            self.w.mix.subtitles_address.set_value(&address);
        }
    }

    /// Notes what a source is doing. Returns whether that's news.
    fn set_source(&self, name: SourceName, state: Option<&'static str>) -> bool {
        let old = {
            let mut states = self.source_states.borrow_mut();
            let slot = states.iter_mut().find(|(source, _)| *source == name);
            slot.map(|(_, old)| std::mem::replace(old, state))
        };
        self.show_sources();
        old != Some(state)
    }

    // Sources.

    fn is_on(&self, name: SourceName) -> bool {
        let settings = self.settings.borrow();
        match name {
            SourceName::YouTube => settings.read_youtube,
            SourceName::AudioPub => settings.read_audiopub,
            SourceName::Mastodon => settings.read_mastodon,
        }
    }

    /// Whether there's a stream or an account to read.
    fn is_set_up(&self, name: SourceName) -> bool {
        match name {
            SourceName::YouTube => !self.w.main.link.get_value().trim().is_empty(),
            SourceName::AudioPub => !self.w.main.audiopub.get_value().trim().is_empty(),
            SourceName::Mastodon => self.mastodon_account().is_some(),
        }
    }

    fn is_reading(&self, name: SourceName) -> bool {
        let stream = self.stream.borrow();
        stream.iter().flatten().any(|reading| reading.name == name)
    }

    /// Gets a source that's set up ready to start.
    fn source(&self, name: SourceName) -> Result<Source, String> {
        match name {
            SourceName::YouTube => {
                let link = self.w.main.link.get_value().trim().to_string();
                self.change(|settings| settings.youtube_link = link.clone());
                deckhand_youtube::video_id_from(&link)
                    .map(|_| Source::YouTube(link))
                    .map_err(|e| e.to_string())
            }
            SourceName::AudioPub => {
                let typed = self.w.main.audiopub.get_value().trim().to_string();
                self.change(|settings| settings.audiopub = typed.clone());
                deckhand_audiopub::target_from(&typed)
                    .map(Source::AudioPub)
                    .map_err(|e| e.to_string())
            }
            SourceName::Mastodon => {
                let account = self.mastodon_account().ok_or("You're not signed in to Mastodon.")?;
                deckhand_mastodon::MastodonSource::new(&account.server, account.token)
                    .map(Source::Mastodon)
                    .map_err(|e| e.to_string())
            }
        }
    }

    /// Starts a source, while chat is being read.
    fn start_source(&self, source: Source) {
        let name = source.name();
        self.stop_source(name);
        let number = self.last_reading.get() + 1;
        self.last_reading.set(number);
        let stop = Arc::new(AtomicBool::new(false));
        if let Some(stream) = self.stream.borrow_mut().as_mut() {
            stream.push(Reading { name, number, stop: stop.clone() });
        }
        self.set_source(name, Some("connecting"));
        self.name_sources();
        let send = self.send.clone();
        source.start(stop, move |event| {
            let _ = send.send(Event::Source(number, name, event));
        });
    }

    /// Stops a source, leaving any others. Its state is left as it was if it
    /// had already stopped.
    fn stop_source(&self, name: SourceName) {
        if !self.is_reading(name) {
            return;
        }
        if let Some(stream) = self.stream.borrow_mut().as_mut() {
            stream.retain(|reading| {
                if reading.name == name {
                    reading.stop.store(true, Ordering::Relaxed);
                }
                reading.name != name
            });
        }
        self.name_sources();
        self.set_source(name, None);
    }

    /// Messages only say where they're from when there are several places.
    fn name_sources(&self) {
        let several = self.stream.borrow().as_ref().is_some_and(|stream| stream.len() > 1);
        self.session.borrow_mut().name_sources = several;
    }

    fn switch_selected_source(&self) {
        let selected = self.w.main.sources.selected();
        let Some(name) = SourceName::ALL.into_iter().find(|n| Some(n.label()) == selected) else {
            return;
        };
        if !self.is_set_up(name) {
            return self.notify(match name {
                SourceName::YouTube => "Enter a YouTube live stream link first",
                SourceName::AudioPub => "Enter an AudioPub username or stream link first",
                SourceName::Mastodon => "Sign in first, with File, Mastodon account",
            });
        }
        // While chat is being read, one that ended or failed can be tried
        // again, so it's whether it's being read that counts.
        let on = if self.stream.borrow().is_some() {
            self.is_reading(name)
        } else {
            self.is_on(name)
        };
        self.turn_source(name, !on);
    }

    /// Turns a source on or off, straight away if chat is being read.
    fn turn_source(&self, name: SourceName, on: bool) {
        self.change(|settings| {
            *match name {
                SourceName::YouTube => &mut settings.read_youtube,
                SourceName::AudioPub => &mut settings.read_audiopub,
                SourceName::Mastodon => &mut settings.read_mastodon,
            } = on;
        });
        let label = name.label();
        if !on {
            self.stop_source(name);
            // It may have ended by itself, which is no longer the news.
            self.set_source(name, None);
            self.notify(&format!("{label} off"));
        } else if self.stream.borrow().is_some() {
            match self.source(name) {
                Ok(source) => {
                    self.start_source(source);
                    self.notify(&format!("Connecting to {label}"));
                }
                Err(error) => self.problem(&error),
            }
        } else {
            self.show_sources();
            self.notify(&format!("{label} on. It connects when you start reading chat."));
        }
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
        let set_up: Vec<SourceName> =
            SourceName::ALL.into_iter().filter(|name| self.is_set_up(*name)).collect();
        if set_up.is_empty() {
            self.w.main.link.set_focus();
            return self.problem(
                "Enter a YouTube live stream link or an AudioPub username, or sign in to \
                 Mastodon from the File menu.",
            );
        }
        let mut sources = Vec::new();
        for name in set_up.into_iter().filter(|name| self.is_on(*name)) {
            match self.source(name) {
                Ok(source) => sources.push(source),
                Err(error) => {
                    match name {
                        SourceName::YouTube => self.w.main.link.set_focus(),
                        SourceName::AudioPub => self.w.main.audiopub.set_focus(),
                        SourceName::Mastodon => {}
                    }
                    return self.problem(&error);
                }
            }
        }
        if sources.is_empty() {
            self.w.main.sources.set_focus();
            return self.problem(
                "Every source is off. Press Space on one in the Sources list to turn it on.",
            );
        }

        // Anything still being said belongs to before the stream.
        self.silence();
        *self.session.borrow_mut() = Session::new(&self.settings.borrow(), now_secs());
        self.no_summary_before.set(0);
        self.show_chat();
        self.show_spoken();
        self.stream_number.set(self.stream_number.get() + 1);
        *self.stream.borrow_mut() = Some(Vec::new());
        let names: Vec<&str> = sources.iter().map(|source| source.name().label()).collect();
        for source in sources {
            self.start_source(source);
        }
        self.w.main.start.set_label(END);
        self.sound(SoundEvent::Start);
        self.notify(&format!("Connecting to {}.", names.join(" and ")));
        // Reading chat needs no key, so only someone who'd hear nothing is told.
        if self.settings.borrow().reading_mode == ReadingMode::SummariesOnly
            && !self.can_think.get()
        {
            self.problem(&format!(
                "Nothing will be read aloud. {} Or set Read aloud to Every message, which is free.",
                self.brain_needs()
            ));
        }
    }

    fn end_stream(&self) {
        let Some(stream) = self.stream.borrow_mut().take() else {
            return self.notify("Deckhand isn't reading any chat");
        };
        for reading in stream {
            reading.stop.store(true, Ordering::Relaxed);
        }
        // Answers already on their way are for a stream that's over.
        self.stream_number.set(self.stream_number.get() + 1);
        self.summarising.set(false);
        self.silence();
        for name in SourceName::ALL {
            self.set_source(name, None);
        }
        self.w.main.start.set_label(START);
        self.sound(SoundEvent::Stop);
        let log = std::mem::take(&mut self.session.borrow_mut().log);
        if !self.settings.borrow().save_log || log.is_empty() {
            return self.notify("Stopped reading chat.");
        }
        let path = log_folder().join(format!("{}.txt", file_stamp()));
        let saved = std::fs::create_dir_all(log_folder())
            .and_then(|()| std::fs::write(&path, log.join("\r\n") + "\r\n"));
        match saved {
            Ok(()) => self.notify("Stopped reading chat. The log is saved."),
            Err(error) => {
                self.problem(&format!(
                    "Stopped reading chat, but the log couldn't be saved: {error}"
                ));
            }
        }
    }

    fn source_event(&self, name: SourceName, event: SourceEvent) {
        let label = name.label();
        match event {
            SourceEvent::Up => {
                if self.set_source(name, Some("connected")) {
                    self.notify(&format!("{label} connected"));
                }
            }
            SourceEvent::NotLive => {
                if self.set_source(name, Some("waiting for the stream to start")) {
                    self.notify(&format!("Not live on {label} yet. Deckhand will keep looking."));
                }
            }
            SourceEvent::Trouble(why) => {
                self.session.borrow_mut().log(&format!("{label} connection trouble: {why}"));
                if self.set_source(name, Some("connection trouble, trying again")) {
                    self.problem(&format!("{label} connection trouble, trying again: {why}"));
                }
            }
            SourceEvent::Stopped(why) if why.is_empty() => {
                self.stop_source(name);
                self.set_source(name, Some("chat has ended"));
                self.notify(&format!("{label} chat has ended"));
            }
            SourceEvent::Stopped(why) => {
                self.stop_source(name);
                self.set_source(name, Some("off, after a problem"));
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

    // Mastodon.

    fn mastodon_account(&self) -> Option<Account> {
        Account::from_secret(&Secret::MastodonAccount.read()?)
    }

    /// Opens the server's page in the browser, and waits there for an answer.
    fn sign_in_to_mastodon(&self, server: String) {
        self.stop_signing_in();
        let number = self.sign_in_number.get() + 1;
        self.sign_in_number.set(number);
        let cancel = Arc::new(AtomicBool::new(false));
        *self.signing_in.borrow_mut() = Some(cancel.clone());
        self.notify("Contacting your server");
        let send = self.send.clone();
        std::thread::spawn(move || {
            let result = SignIn::start(&server).map_err(NotSignedIn::from).and_then(|sign_in| {
                let _ = send.send(Event::MastodonPage(number, sign_in.page.clone()));
                sign_in.finish(&cancel)
            });
            let _ = send.send(Event::MastodonSignedIn(number, result));
        });
    }

    fn stop_signing_in(&self) {
        if let Some(cancel) = self.signing_in.borrow_mut().take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn mastodon_page(&self, page: &str) {
        let how = wxdragon::utils::BrowserLaunchFlags::Default;
        if wxdragon::utils::launch_default_browser(page, how) {
            self.notify("Your server is open in your browser. Choose Authorize there.");
        } else {
            self.stop_signing_in();
            self.problem("Couldn't open your browser");
        }
    }

    fn mastodon_signed_in(&self, result: Result<Account, NotSignedIn>) {
        self.signing_in.borrow_mut().take();
        match result {
            Ok(account) => match Secret::MastodonAccount.store(&account.to_secret()) {
                Ok(()) => {
                    self.change(|settings| settings.read_mastodon = true);
                    self.notify(&format!("Signed in to Mastodon as {}", account.name));
                    self.show_sources();
                    // Already reading chat, so there's no reason to wait.
                    if self.stream.borrow().is_some() {
                        self.turn_source(SourceName::Mastodon, true);
                    }
                }
                Err(error) => self.problem(&error),
            },
            Err(NotSignedIn::Cancelled) => self.notify("Mastodon sign-in stopped"),
            Err(NotSignedIn::Refused) => {
                self.notify("Not signed in, as Deckhand wasn't given access");
            }
            Err(NotSignedIn::Failed(why)) => {
                self.problem(&format!("Couldn't sign in to Mastodon. {why}"));
            }
        }
    }

    fn sign_out_of_mastodon(&self, account: Account) {
        if let Err(error) = Secret::MastodonAccount.store("") {
            return self.problem(&error);
        }
        self.stop_source(SourceName::Mastodon);
        self.set_source(SourceName::Mastodon, None);
        self.notify("Signed out of Mastodon");
        let send = self.send.clone();
        std::thread::spawn(move || {
            let _ = send.send(Event::MastodonSignedOut(account.sign_out().is_ok()));
        });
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
            return self.notify(&format!("Type what {} should say first", self.name()));
        }
        self.w.main.text.set_value("");
        self.say(text, Priority::Urgent);
    }

    /// Stops the voice and empties the queue. Returns how many lines were
    /// waiting.
    fn silence(&self) -> usize {
        self.hush();
        self.session.borrow_mut().stop_talking()
    }

    /// Cuts off the line being spoken.
    fn hush(&self) {
        *self.talking.borrow_mut() = Talking::Nothing;
        self.audio.borrow_mut().stop_talking();
        if self.settings.borrow().voice_engine == VoiceEngine::ScreenReader {
            speech::stop();
        }
        if let Some(overlay) = &self.overlay {
            overlay.clear();
        }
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

    /// What writes summaries and answers, if it has what it needs.
    fn provider_config(&self) -> Option<OpenAiConfig> {
        let mut settings = self.settings.borrow().clone();
        let key = |secret: Secret| secret.read().map(ApiKey::new);
        let (base_url, api_key) = match settings.brain {
            Brain::OpenAi => (OPENAI.to_string(), key(Secret::OpenAiKey)?),
            Brain::Cloudflare if settings.cloudflare_account.is_empty() => return None,
            Brain::Cloudflare => {
                (cloudflare_address(&settings.cloudflare_account), key(Secret::CloudflareToken)?)
            }
            Brain::Other if settings.other_url.is_empty() => return None,
            // A server on this PC seldom needs a key, but one has to be sent.
            Brain::Other => (
                settings.other_url.clone(),
                key(Secret::OtherKey).unwrap_or_else(|| ApiKey::new("none")),
            ),
        };
        let model = settings.brain_model().clone();
        if model.is_empty() {
            return None;
        }
        Some(OpenAiConfig {
            api_key,
            base_url,
            model,
            steady: settings.brain == Brain::Other,
            pricing: Pricing {
                input_cents_per_million: settings.input_cents_per_million,
                output_cents_per_million: settings.output_cents_per_million,
            },
            ..OpenAiConfig::default()
        })
    }

    fn check_brain(&self) {
        self.can_think.set(self.provider_config().is_some());
    }

    /// What to do about `provider_config` having nothing.
    fn brain_needs(&self) -> &'static str {
        match self.settings.borrow().brain {
            Brain::OpenAi => {
                "This needs an OpenAI key. Add it with File, Accounts and keys, or choose \
                 another provider with File, Summaries and answers."
            }
            Brain::Cloudflare => {
                "This needs your Cloudflare account ID and API token. Add them with File, \
                 Accounts and keys."
            }
            Brain::Other => {
                "This needs a model. Choose one with File, Summaries and answers."
            }
        }
    }

    /// The voice in use, `None` for the screen reader's, or what it needs.
    fn make_voice(&self) -> Result<Option<Voice>, String> {
        let settings = self.settings.borrow();
        let key = |secret: Secret, name: &str| {
            let missing = || format!("The voice needs your {name}. {ADD_KEY}");
            secret.read().map(ApiKey::new).ok_or_else(missing)
        };
        Ok(Some(match settings.voice_engine {
            VoiceEngine::ScreenReader => return Ok(None),
            VoiceEngine::Windows => Voice::Windows {
                name: settings.windows_voice.clone(),
                rate: settings.windows_voice_rate,
            },
            VoiceEngine::OpenAi => Voice::Service(Box::new(OpenAiVoice::new(
                key(Secret::OpenAiKey, "OpenAI key")?,
                &settings.openai_speech_model,
                &settings.openai_voice,
            ))),
            VoiceEngine::Google => Voice::Service(Box::new(GoogleVoice::new(
                key(Secret::GoogleKey, "Google Cloud key")?,
                &settings.google_voice,
            ))),
            VoiceEngine::Polly => Voice::Service(Box::new(Polly::new(
                key(Secret::AwsKeyId, "Amazon Polly access key ID")?,
                key(Secret::AwsSecret, "Amazon Polly secret access key")?,
                &settings.aws_region,
                &settings.polly_voice,
            ))),
            VoiceEngine::ElevenLabs => {
                let key = key(Secret::ElevenLabsKey, "ElevenLabs key")?;
                if settings.elevenlabs_voice.is_empty() {
                    return Err("Choose an ElevenLabs voice with File, Voice.".into());
                }
                Voice::Service(Box::new(ElevenLabs::new(
                    key,
                    &settings.elevenlabs_voice,
                    &settings.elevenlabs_model,
                )))
            }
            VoiceEngine::Other => {
                Voice::Service(Box::new(OpenAiCompatible::new(OpenAiConfig {
                    api_key: ApiKey::new(
                        Secret::OtherKey.read().unwrap_or_else(|| "none".to_string()),
                    ),
                    base_url: settings.other_url.clone(),
                    tts_model: settings.other_speech_model.clone(),
                    tts_voice: settings.other_voice.clone(),
                    ..OpenAiConfig::default()
                })))
            }
        }))
    }

    /// Asks a service something on a worker thread, for the open dialog.
    fn ask_for(
        &self,
        ask: impl FnOnce() -> Offers + Send + 'static,
        take: impl FnOnce(&App, Offers) + 'static,
    ) {
        let number = self.last_asked.get() + 1;
        self.last_asked.set(number);
        self.asked.borrow_mut().insert(number, Box::new(take));
        let send = self.send.clone();
        std::thread::spawn(move || {
            let _ = send.send(Event::Offers(number, ask()));
        });
    }

    /// Forgets what was asked, as the dialog that wanted it has closed.
    fn stop_asking(&self) {
        self.asked.borrow_mut().clear();
    }

    fn offered(&self, number: u64, offers: Offers) {
        let take = self.asked.borrow_mut().remove(&number);
        if let Some(take) = take {
            take(self, offers);
        }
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
        match self.make_voice() {
            Ok(Some(voice)) => {
                let _ = self.voice.send(voice::Request { id: number, text, voice });
            }
            Ok(None) => {
                speech::announce(&text, false);
                self.line_begins(number, Ok(false));
            }
            Err(why) => self.line_begins(number, Err(why)),
        }
    }

    fn is_preparing(&self, number: u64) -> bool {
        matches!(&*self.talking.borrow(), Talking::Preparing(id, _) if *id == number)
    }

    /// A line's sound is ready, or couldn't be made.
    fn speech_ready(&self, number: u64, speech: Result<Speech, String>) {
        // The service charges for it, wanted or not.
        if let Ok(speech) = &speech
            && speech.billed_characters > 0
        {
            self.usage.borrow_mut().record_tts(speech.billed_characters);
            self.show_usage();
        }
        // It may have been told to stop in the meantime.
        if self.is_preparing(number) {
            let played = speech.and_then(|speech| self.audio.borrow_mut().say(&speech.sound));
            self.line_begins(number, played.map(|()| true));
        }
    }

    /// Shows a line as subtitles as it's spoken, or in place of speaking it.
    /// `played` says whether Deckhand is playing it, rather than the screen
    /// reader, which doesn't say when it's done.
    fn line_begins(&self, number: u64, played: Result<bool, String>) {
        let line = match &*self.talking.borrow() {
            Talking::Preparing(id, line) if *id == number => line.clone(),
            _ => return,
        };
        if let Some(event) = SoundEvent::for_kind(line.kind) {
            self.sound(event);
        }
        if self.settings.borrow().subtitles
            && let Some(overlay) = &self.overlay
        {
            overlay.show_line(&line);
        }
        // Long enough to read or hear: about 15 characters a second.
        let time = Duration::from_millis((line.text.chars().count() as u64 * 66).max(1000));
        *self.talking.borrow_mut() = match played {
            Ok(true) => Talking::Aloud,
            _ => Talking::Shown(Instant::now() + time),
        };
        match played {
            Ok(_) => self.voice_problem.borrow_mut().clear(),
            Err(error) => {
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
        if !self.can_think.get() {
            return self.problem(self.brain_needs());
        }
        if self.settings.borrow().transcriber == Transcriber::ThisPc {
            if !whisper::supported() {
                return self.problem(
                    "This PC's processor is too old for speech to text. Choose OpenAI with \
                     File, Speech to text.",
                );
            }
            if !self.whisper_model().is_downloaded() {
                return dialogs::offer_download(self);
            }
        } else if Secret::OpenAiKey.read().is_none() {
            return self.problem(&format!("Hearing you needs your OpenAI key. {ADD_KEY}"));
        }
        // Only the line being spoken is cut off. The rest waits.
        self.hush();
        self.session.borrow_mut().queue.interrupt_current();
        let number = self.question_number.get() + 1;
        self.question_number.set(number);
        let stop = Arc::new(AtomicBool::new(false));
        *self.listening.borrow_mut() = Some(stop.clone());
        self.w.main.talk.set_label(FINISH_TALKING);
        crate::acc::name(&self.w.main.talk, "Finish talking");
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
        self.use_name();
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
            Heard::Nothing => self.problem(&format!(
                "{} didn't hear anything. Check the microphone on the Devices tab.",
                self.name()
            )),
            Heard::Failed(error) => self.problem(&format!("{error}.")),
            Heard::Recording { samples, rate } => {
                let online = self.settings.borrow().transcriber == Transcriber::OpenAi;
                let config = OpenAiConfig {
                    api_key: ApiKey::new(Secret::OpenAiKey.read().unwrap_or_default()),
                    transcription_model: self.settings.borrow().openai_transcription_model.clone(),
                    ..OpenAiConfig::default()
                };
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
                let name = self.name();
                return self.problem(&format!("{name} couldn't make out what you said: {error}."));
            }
        };
        if billed_minutes > 0.0 {
            self.usage.borrow_mut().record_transcription(billed_minutes);
            self.show_usage();
        }
        if words.is_empty() {
            return self.problem(&format!("{} didn't catch any words.", self.name()));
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
        let persona = self.settings.borrow().persona();
        let rules = self.session.borrow().rules.clone();
        let recent = self.session.borrow().recent().to_vec();
        std::thread::spawn(move || {
            let mut brain = OpenAiCompatible::new(config);
            let result = match purpose {
                Purpose::Summary => brain.summarise(&batch, &persona, &rules),
                Purpose::Answer => brain.answer(&question, &recent, &persona, &rules),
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
        let few = self.session.borrow_mut().read_out_few(now_secs());
        if let Some(text) = few {
            self.sound(SoundEvent::Summary);
            return self.say(text, Priority::High);
        }
        let Some(config) = self.provider_config() else {
            if asked {
                self.problem(&format!("{} What you missed is kept.", self.brain_needs()));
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
            return self.problem(self.brain_needs());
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
            Err(error) => self.problem(&format!("Asking {} failed: {error}.", self.name())),
        }
    }

    // The window.

    fn tick(&self) {
        while let Ok(event) = self.receive.try_recv() {
            match event {
                Event::Source(number, name, event) => {
                    let current = self
                        .stream
                        .borrow()
                        .iter()
                        .flatten()
                        .any(|reading| reading.number == number);
                    if current {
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
                Event::MastodonPage(number, page) => {
                    if number == self.sign_in_number.get() {
                        self.mastodon_page(&page);
                    }
                }
                Event::MastodonSignedIn(number, result) => {
                    if number == self.sign_in_number.get() {
                        self.mastodon_signed_in(result);
                    }
                }
                Event::MastodonSignedOut(told) => {
                    if !told {
                        self.notify(
                            "Your Mastodon server couldn't be told you signed out. You can \
                             remove Deckhand there, under your account's authorized apps.",
                        );
                    }
                }
                Event::Offers(number, offers) => self.offered(number, offers),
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
            && self.can_think.get()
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
            ID_ACCOUNTS => dialogs::accounts(self),
            ID_PERSONALITY => dialogs::personality(self),
            ID_PROVIDER => dialogs::provider(self),
            ID_VOICE => dialogs::voice(self),
            ID_MASTODON => dialogs::mastodon(self),
            ID_SPEECH_TO_TEXT => dialogs::speech_to_text(self),
            ID_HOTKEY => hotkey::edit(self),
            ID_TALK => self.talk(),
            ID_EXIT => {
                self.w.frame.close(false);
            }
            ID_CHECK_UPDATES => updates::check(self, CheckTrigger::Manual),
            ID_UPDATES_AT_START => {
                let on = !self.settings.borrow().check_for_updates;
                self.change(|settings| settings.check_for_updates = on);
                if let Some(bar) = self.w.frame.get_menu_bar() {
                    bar.check_item(ID_UPDATES_AT_START, on);
                }
                self.notify(if on {
                    "Deckhand will check for updates when it starts"
                } else {
                    "Deckhand won't check for updates by itself"
                });
            }
            ID_ABOUT => dialogs::about(self),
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

fn menu_bar(updates_at_start: bool) -> MenuBar {
    let file = Menu::builder()
        .append_item(ID_PERSONALITY, "&Personality...", "")
        .append_item(ID_ACCOUNTS, "Accounts and &keys...", "")
        .append_item(ID_PROVIDER, "Summaries and &answers...", "")
        .append_item(ID_VOICE, "&Voice...", "")
        .append_item(ID_SPEECH_TO_TEXT, "&Speech to text...", "")
        .append_item(ID_MASTODON, "&Mastodon account...", "")
        .append_item(ID_HOTKEY, "&Global hotkey...", "")
        .append_separator()
        .append_item(ID_EXIT, "E&xit\tAlt+F4", "")
        .build();
    let deckhand = Menu::builder()
        .append_item(ID_START, "&Start or stop reading chat\tCtrl+E", "")
        .append_item(ID_TALK, "Tal&k\tCtrl+T", "")
        .append_item(ID_CHECK_IN, "&Check in\tCtrl+K", "")
        .append_item(ID_STOP, "S&top talking\tCtrl+.", "")
        .build();
    let mut view = Menu::builder();
    for (index, name) in tabs::NAMES.iter().enumerate() {
        let label = format!("&{name}\tCtrl+{}", index + 1);
        view = view.append_item(ID_TAB_FIRST + index as Id, &label, "");
    }
    let help = Menu::builder()
        .append_item(ID_CHECK_UPDATES, "Check for &updates...", "")
        .append_check_item(ID_UPDATES_AT_START, "Check for updates when Deckhand &starts", "")
        .append_separator()
        .append_item(ID_ABOUT, "&About Galactic Deckhand", "")
        .build();
    help.check_item(ID_UPDATES_AT_START, updates_at_start);
    MenuBar::builder()
        .append(file, "&File")
        .append(deckhand, "&Deckhand")
        .append(view.build(), "&View")
        .append(help, "&Help")
        .build()
}

/// The saved sign-in code for the dashboard, or a new one the first time.
fn dashboard_access() -> Result<Access, String> {
    if let Some(access) = Secret::DashboardAccess.read().and_then(|s| Access::from_secret(&s)) {
        return Ok(access);
    }
    let access = Access::new().map_err(|e| format!("no sign-in code could be made: {e}"))?;
    Secret::DashboardAccess.store(&access.to_secret())?;
    Ok(access)
}

pub fn build() {
    let (settings, settings_notice) = Settings::load(&settings::folder());
    let access = dashboard_access();
    // Everyone on the network, or only this PC.
    let from = if settings.phone_dashboard { "0.0.0.0" } else { "127.0.0.1" };
    let overlay = access.clone().and_then(|access| {
        OverlayServer::start((from, settings.overlay_port), access)
            .map_err(|e| format!("port {} couldn't be used: {e}", settings.overlay_port))
    });
    let overlay_problem = overlay.as_ref().err().map(|error| {
        format!(
            "Subtitles and the dashboard are off, because {error} \
             You can choose another port on the Mix tab, then start Deckhand again."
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
    let mix = tabs::mix(&forms[2], &settings, overlay.as_ref(), access.as_ref().ok());
    let focus_rules = tabs::rules(&forms[3], &settings);
    let devices = tabs::devices(&forms[4], &settings);
    let usage = tabs::usage(&forms[5], &settings);
    notebook.set_selection(0);
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    sizer.add(&notebook, 1, SizerFlag::Expand, 0);
    root.set_sizer(sizer, true);
    let status = frame.create_status_bar(1, 0, ID_ANY as Id, "statusBar");
    frame.set_menu_bar(menu_bar(settings.check_for_updates));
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
        last_reading: Cell::new(0),
        stream_number: Cell::new(0),
        source_states: RefCell::new(SourceName::ALL.map(|name| (name, None))),
        listening: RefCell::new(None),
        question_number: Cell::new(0),
        signing_in: RefCell::new(None),
        sign_in_number: Cell::new(0),
        downloading: Cell::new(false),
        asked: RefCell::new(HashMap::new()),
        last_asked: Cell::new(0),
        can_think: Cell::new(false),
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
    app.check_brain();
    app.use_name();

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
            app.stop_signing_in();
            hotkey::unregister();
            if app.stream.borrow().is_some() {
                app.end_stream();
            }
            let link = app.w.main.link.get_value().trim().to_string();
            let audiopub = app.w.main.audiopub.get_value().trim().to_string();
            app.change(|settings| {
                settings.youtube_link = link;
                settings.audiopub = audiopub;
            });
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
    // After an update, Windows would open the new copy behind other windows.
    ship_shape::ui::bring_to_front_after_update(&frame);
    app.w.main.link.set_focus();
    app.open_audio(false);
    hotkey::register(&app);
    for notice in [settings_notice, overlay_problem].into_iter().flatten() {
        app.notify(&notice);
    }
    if app.settings.borrow().check_for_updates {
        updates::check(&app, CheckTrigger::Automatic);
    }
}
