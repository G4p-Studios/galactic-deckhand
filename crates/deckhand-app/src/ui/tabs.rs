//! The six tabs: Main, Log, Mix, Rules, Devices and Usage. Each is built with
//! its controls' handlers; what the handlers do is mostly in the module above.

use super::form::Form;
use super::*;
use crate::settings::ReadingMode;

pub const NAMES: [&str; 6] = ["Main", "Log", "Mix", "Rules", "Devices", "Usage"];

pub struct MainTab {
    pub link: TextCtrl,
    pub audiopub: TextCtrl,
    pub start: Button,
    pub sources: QuietList<&'static str>,
    pub chat: QuietList<String>,
    pub text: TextCtrl,
    pub ask: Button,
    pub talk: Button,
    pub panel: Panel,
}

pub fn main(form: &Form, settings: &Settings) -> MainTab {
    let link = form.text(
        "YouTube live stream link",
        &settings.youtube_link,
        TextCtrlStyle::ProcessEnter,
    );
    // What the Sources list says depends on whether there is one.
    link.on_text_changed(|_| with_app(App::show_sources));
    link.on_text_enter(|_| with_app(App::start_or_end));
    let audiopub = form.text(
        "AudioPub username or live stream link",
        &settings.audiopub,
        TextCtrlStyle::ProcessEnter,
    );
    audiopub.on_text_changed(|_| with_app(App::show_sources));
    audiopub.on_text_enter(|_| with_app(App::start_or_end));
    let [start] = form.buttons([START]);
    start.on_click(|_| with_app(App::start_or_end));
    let sources: QuietList<&'static str> = form.list("Sources, Space turns one on or off", 0);
    sources.on_space(|| with_app(App::switch_selected_source));
    sources.on_activate(|| with_app(App::switch_selected_source));
    sources.on_key_down(|event| {
        let enter = matches!(event, WindowEventData::Keyboard(key)
            if matches!(key.get_key_code(), Some(WXK_RETURN | WXK_NUMPAD_ENTER)));
        if enter {
            with_app(App::switch_selected_source);
        }
        enter
    });
    let chat = form.list("Chat", 1);
    chat.set_start_at_end(true);

    let text = form.text("Speak text", "", TextCtrlStyle::ProcessEnter);
    text.on_text_enter(|_| with_app(App::speak_text));
    // `App::use_name` names the bot on the buttons that are for it.
    let [speak, ask, talk, check_in, stop] =
        form.buttons(["S&peak", "&Ask", "Tal&k", "&Check in", "S&top talking"]);
    talk.on_click(|_| with_app(App::talk));
    speak.on_click(|_| with_app(App::speak_text));
    ask.on_click(|_| with_app(App::ask));
    check_in.on_click(|_| with_app(|app| app.summarise(true)));
    stop.on_click(|_| with_app(App::stop_talking));

    let reading = form.choice(
        "Read aloud",
        &["Every message", "Summaries only", "Every message, and summaries of what was missed"],
        settings.reading_mode as usize,
    );
    reading.on_selection_changed(move |_| {
        let mode = match reading.get_selection() {
            Some(0) => ReadingMode::EveryMessage,
            Some(1) => ReadingMode::SummariesOnly,
            _ => ReadingMode::Both,
        };
        with_app(|app| app.change(|settings| settings.reading_mode = mode));
    });
    MainTab { link, audiopub, start, sources, chat, text, ask, talk, panel: form.panel }
}

pub fn log(form: &Form, settings: &Settings) -> QuietList<usize> {
    let list = form.list("Said aloud", 1);
    list.set_start_at_end(true);
    let [clear] = form.buttons(["&Clear log"]);
    clear.on_click(|_| {
        with_app(|app| {
            app.session.borrow_mut().spoken.clear();
            app.show_spoken();
            app.notify("Log cleared");
        });
    });
    let save = form.check("&Save a log file when I stop reading chat", settings.save_log);
    save.on_toggled(move |_| {
        with_app(|app| app.change(|settings| settings.save_log = save.get_value()));
    });
    form.text(
        "Log folder",
        &log_folder().to_string_lossy(),
        TextCtrlStyle::ReadOnly,
    );
    let [open] = form.buttons(["&Open log folder"]);
    open.on_click(|_| {
        with_app(|app| {
            let folder = log_folder();
            let opened = std::fs::create_dir_all(&folder)
                .and_then(|()| std::process::Command::new("explorer").arg(&folder).spawn());
            if let Err(error) = opened {
                app.problem(&format!("Couldn't open the log folder: {error}"));
            }
        });
    });
    list
}

pub struct MixTab {
    pub voice: Slider,
    pub subtitles_address: TextCtrl,
}

pub fn mix(
    form: &Form,
    settings: &Settings,
    overlay: Option<&OverlayServer>,
    access: Option<&Access>,
) -> MixTab {
    let voice = form.slider("Voice on the stream output", settings.voice_volume);
    voice.on_slider(move |_| {
        with_app(|app| app.change(|settings| settings.voice_volume = percent(&voice)));
    });
    let cues = form.slider("Sound cues on the stream output", settings.cue_volume);
    cues.on_slider(move |_| {
        with_app(|app| app.change(|settings| settings.cue_volume = percent(&cues)));
    });

    let subtitles = form.check("Show su&btitles", settings.subtitles);
    subtitles.on_toggled(move |_| {
        with_app(|app| {
            app.change(|settings| settings.subtitles = subtitles.get_value());
            if !subtitles.get_value()
                && let Some(overlay) = &app.overlay
            {
                overlay.clear();
            }
        });
    });
    let size = form.spin("Subtitle size", (16, 160), settings.subtitle_size as i32);
    size.on_value_changed(move |_| {
        with_app(|app| {
            app.change(|settings| settings.subtitle_size = size.value() as u32);
            app.show_subtitles_address();
        });
    });
    let place = form.choice(
        "Subtitle position",
        &["Bottom", "Top"],
        settings.subtitles_at_top as usize,
    );
    place.on_selection_changed(move |_| {
        with_app(|app| {
            app.change(|settings| settings.subtitles_at_top = place.get_selection() == Some(1));
            app.show_subtitles_address();
        });
    });
    let not_running = "Not running";
    let subtitles_address = form.text(
        "Subtitles address, for an OBS browser source",
        &overlay.map_or(not_running.into(), |overlay| subtitles_address(settings, overlay)),
        TextCtrlStyle::ReadOnly,
    );
    let [copy] = form.buttons(["&Copy subtitles address"]);
    copy.on_click(move |_| {
        with_app(|app| app.copy(&subtitles_address.get_value(), "Subtitles address"));
    });
    let phone = form.check(
        "Let &phones on my network use the dashboard, from the next time Deckhand starts",
        settings.phone_dashboard,
    );
    phone.on_toggled(move |_| {
        with_app(|app| app.change(|settings| settings.phone_dashboard = phone.get_value()));
    });
    let dashboard = form.text(
        if settings.phone_dashboard {
            "Dashboard address, for this PC and your phone"
        } else {
            "Dashboard address, on this PC only"
        },
        &overlay.map_or(not_running.into(), OverlayServer::dashboard_url),
        TextCtrlStyle::ReadOnly,
    );
    let [copy] = form.buttons(["Copy das&hboard address"]);
    copy.on_click(move |_| {
        with_app(|app| app.copy(&dashboard.get_value(), "Dashboard address"));
    });
    let code = form.text(
        "Dashboard sign-in code",
        &access.map_or("None, as it couldn't be made".into(), Access::code),
        TextCtrlStyle::ReadOnly,
    );
    let [new_code] = form.buttons(["&New sign-in code"]);
    new_code.on_click(move |_| {
        with_app(|app| {
            if let Some(access) = app.change_dashboard_code() {
                code.set_value(&access.code());
                app.notify("New code made. Any phone that was signed in needs it.");
            }
        });
    });
    let port = form.spin(
        "Port for both addresses, used from the next time Deckhand starts",
        (1024, 65535),
        settings.overlay_port.into(),
    );
    port.on_value_changed(move |_| {
        with_app(|app| app.change(|settings| settings.overlay_port = port.value() as u16));
    });
    MixTab { voice, subtitles_address }
}

fn percent(slider: &Slider) -> u32 {
    slider.value().clamp(0, 100) as u32
}

/// The lists on the Rules tab.
#[derive(Clone, Copy)]
pub enum Entries {
    Rules,
    Words,
    Users,
}

impl Entries {
    fn of(self, settings: &Settings) -> &Vec<String> {
        match self {
            Entries::Rules => &settings.rules,
            Entries::Words => &settings.blocked_words,
            Entries::Users => &settings.blocked_users,
        }
    }

    fn of_mut(self, settings: &mut Settings) -> &mut Vec<String> {
        match self {
            Entries::Rules => &mut settings.rules,
            Entries::Words => &mut settings.blocked_words,
            Entries::Users => &mut settings.blocked_users,
        }
    }

    fn when_empty(self) -> &'static str {
        match self {
            Entries::Rules => "No standing rules set.",
            Entries::Words => "No blocked words.",
            Entries::Users => "No blocked users.",
        }
    }
}

struct EntryList {
    entries: Entries,
    list: QuietList<String>,
    field: TextCtrl,
}

impl EntryList {
    fn show(&self, settings: &Settings, select: Select<String>) {
        let entries = self.entries.of(settings);
        let rows = if entries.is_empty() {
            let text = self.entries.when_empty().to_string();
            vec![(text.clone(), text)]
        } else {
            entries.iter().map(|entry| (entry.clone(), entry.clone())).collect()
        };
        self.list.update_labelled(rows, select);
    }

    fn add(&self, app: &App) {
        let entry = self.field.get_value().trim().to_string();
        self.field.set_focus();
        if entry.is_empty() {
            return app.notify("Type something to add first");
        }
        if self.entries.of(&app.settings.borrow()).contains(&entry) {
            return app.notify("That's already in the list");
        }
        app.change(|settings| self.entries.of_mut(settings).push(entry.clone()));
        self.field.set_value("");
        self.show(&app.settings.borrow(), Select::Key(entry.clone()));
        app.notify(&format!("Added {entry}"));
    }

    fn remove(&self, app: &App) {
        let entry = self
            .list
            .selected()
            .filter(|entry| self.entries.of(&app.settings.borrow()).contains(entry));
        let Some(entry) = entry else {
            return app.notify("There's nothing selected to remove");
        };
        app.change(|settings| self.entries.of_mut(settings).retain(|e| *e != entry));
        self.show(&app.settings.borrow(), Select::Keep);
        app.notify(&format!("Removed {entry}"));
    }
}

fn entry_list(
    form: &Form,
    settings: &Settings,
    entries: Entries,
    [name, new, add, remove]: [&str; 4],
) -> Rc<EntryList> {
    let list = form.list(name, 1);
    let field = form.text(new, "", TextCtrlStyle::ProcessEnter);
    let editor = Rc::new(EntryList { entries, list, field });
    editor.show(settings, Select::Start);
    let [add, remove] = form.buttons([add, remove]);
    let e = editor.clone();
    field.on_text_enter(move |_| with_app(|app| e.add(app)));
    let e = editor.clone();
    add.on_click(move |_| with_app(|app| e.add(app)));
    let e = editor.clone();
    remove.on_click(move |_| with_app(|app| e.remove(app)));
    editor
}

/// Returns a function that puts the focus on the first list.
pub fn rules(form: &Form, settings: &Settings) -> Box<dyn Fn()> {
    let rules = entry_list(
        form,
        settings,
        Entries::Rules,
        ["Standing rules", "New rule", "&Add rule", "&Remove rule"],
    );
    let [clear] = form.buttons(["&Clear all rules"]);
    let e = rules.clone();
    clear.on_click(move |_| {
        with_app(|app| {
            app.change(|settings| settings.rules.clear());
            e.show(&app.settings.borrow(), Select::Start);
            app.notify("No standing rules set.");
        });
    });
    entry_list(
        form,
        settings,
        Entries::Words,
        ["Blocked words", "New blocked word", "Block &word", "Unbl&ock word"],
    );
    entry_list(
        form,
        settings,
        Entries::Users,
        ["Blocked users", "New blocked user, by display name", "Block &user", "Unbloc&k user"],
    );
    let strip = form.check("&Leave links out of what's read aloud", settings.strip_urls);
    strip.on_toggled(move |_| {
        with_app(|app| app.change(|settings| settings.strip_urls = strip.get_value()));
    });
    let longest = form.spin(
        "Longest message read in full, in characters, or 0 for any length",
        (0, 5000),
        settings.max_spoken_length as i32,
    );
    longest.on_value_changed(move |_| {
        with_app(|app| {
            app.change(|settings| settings.max_spoken_length = longest.value().max(0) as usize);
        });
    });
    Box::new(move || rules.list.set_focus())
}

const DEFAULT_DEVICE: &str = "Windows default";
const NO_DEVICE: &str = "None, OBS captures my playback device";

pub struct DevicesTab {
    pub playback: Choice,
    stream: Choice,
    microphone: Choice,
    pack: Choice,
    about_pack: TextCtrl,
}

pub fn devices(form: &Form, settings: &Settings) -> DevicesTab {
    let playback = form.choice("Your playback device", &[], 0);
    let stream = form.choice("Stream output, for OBS to capture the voice and sound cues on their own", &[], 0);
    let microphone = form.choice("Microphone for voice input", &[], 0);
    let pack = form.choice("Sound pack", &[], 0);
    let about_pack = form.text("About this sound pack", "", TextCtrlStyle::ReadOnly);
    pack.on_selection_changed(move |_| describe_pack(&pack, &about_pack));
    let [apply, refresh] = form.buttons(["&Apply", "&Refresh devices"]);
    apply.on_click(|_| {
        with_app(|app| {
            let tab = &app.w.devices;
            let chosen = |choice: &Choice, none: &str| {
                choice.get_string_selection().filter(|name| name != none).unwrap_or_default()
            };
            app.change(|settings| {
                settings.playback_device = chosen(&tab.playback, DEFAULT_DEVICE);
                settings.stream_device = chosen(&tab.stream, NO_DEVICE);
                settings.microphone = chosen(&tab.microphone, DEFAULT_DEVICE);
                settings.sound_pack = chosen(&tab.pack, "");
            });
            app.open_audio(true);
        });
    });
    refresh.on_click(|_| {
        with_app(|app| {
            let tab = &app.w.devices;
            let current = |choice: &Choice| choice.get_string_selection().unwrap_or_default();
            tab.fill(
                &current(&tab.playback),
                &current(&tab.stream),
                &current(&tab.microphone),
                &current(&tab.pack),
            );
            app.notify("Devices refreshed");
        });
    });
    let tab = DevicesTab { playback, stream, microphone, pack, about_pack };
    tab.fill(
        &settings.playback_device,
        &settings.stream_device,
        &settings.microphone,
        &settings.sound_pack,
    );
    tab
}

impl DevicesTab {
    /// Lists what's there now. Something chosen that's gone stays listed, so
    /// that it isn't quietly swapped for something else.
    fn fill(&self, playback: &str, stream: &str, microphone: &str, pack: &str) {
        let names = crate::audio::output_devices();
        let fill = |choice: &Choice, first: Option<&str>, names: &[String], chosen: &str| {
            let mut all: Vec<&str> = first.into_iter().collect();
            all.extend(names.iter().map(String::as_str));
            if !chosen.is_empty() && !all.contains(&chosen) {
                all.push(chosen);
            }
            choice.clear();
            for name in &all {
                choice.append(name);
            }
            let selected = all.iter().position(|name| *name == chosen).unwrap_or(0);
            choice.set_selection(selected as u32);
        };
        fill(&self.playback, Some(DEFAULT_DEVICE), &names, playback);
        fill(&self.stream, Some(NO_DEVICE), &names, stream);
        let microphones = crate::microphone::names();
        fill(&self.microphone, Some(DEFAULT_DEVICE), &microphones, microphone);
        fill(&self.pack, None, &sound_packs(), pack);
        describe_pack(&self.pack, &self.about_pack);
    }
}

fn describe_pack(pack: &Choice, about: &TextCtrl) {
    let name = pack.get_string_selection().unwrap_or_default();
    about.set_value(&sound_pack(&name).describe());
}

/// The folders beside the program's sounds.
fn sound_packs() -> Vec<String> {
    let mut packs: Vec<String> = std::fs::read_dir(sounds_folder())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    packs.sort();
    packs
}

pub fn usage(form: &Form, settings: &Settings) -> QuietList<usize> {
    let list = form.list("Usage since Deckhand started or was reset", 1);
    let price = |name, cents: f64, set: fn(&mut Settings, f64)| {
        let field = form.text(name, &cents.to_string(), TextCtrlStyle::Default);
        field.on_text_changed(move |_| {
            // Half-typed numbers are left until they make sense.
            if let Ok(cents) = field.get_value().trim().parse::<f64>()
                && cents.is_finite()
                && cents >= 0.0
            {
                with_app(|app| app.change(|settings| set(settings, cents)));
            }
        });
    };
    price(
        "Price in cents per million input tokens, or 0 if unknown",
        settings.input_cents_per_million,
        |settings, cents| settings.input_cents_per_million = cents,
    );
    price(
        "Price in cents per million output tokens, or 0 if unknown",
        settings.output_cents_per_million,
        |settings, cents| settings.output_cents_per_million = cents,
    );
    let [reset] = form.buttons(["&Reset usage"]);
    reset.on_click(|_| {
        with_app(|app| {
            *app.usage.borrow_mut() = UsageTracker::new();
            app.show_usage();
            app.notify("Usage reset");
        });
    });
    list
}
