//! The dialogs for accounts and providers, off the File menu. A saved secret
//! is never shown again, only whether there is one.

use super::form::Form;
use super::*;
use crate::settings::{Transcriber, VoiceEngine};

struct Asking {
    dialog: Dialog,
    form: Form,
}

impl Asking {
    fn new(app: &App, title: &str) -> Self {
        let dialog = Dialog::builder(&app.w.frame, title).build();
        let form = Form::new(&dialog);
        Self { dialog, form }
    }

    /// A field for a secret, and, if there's one saved, a way to forget it.
    fn secret(&self, name: &str, saved: bool) -> (TextCtrl, Option<CheckBox>) {
        let label = if saved {
            format!("{name}. One is saved; leave this blank to keep it")
        } else {
            name.to_string()
        };
        let field = self.form.text(&label, "", TextCtrlStyle::Password);
        let forget = saved.then(|| {
            self.form
                .check(&format!("&Forget the saved {}", name.to_lowercase()), false)
        });
        (field, forget)
    }

    /// Adds Save and Cancel and shows the dialog. Returns whether to save.
    fn run(&self, focus: &impl WxWidget) -> bool {
        let row = BoxSizer::builder(Orientation::Horizontal).build();
        for (label, id) in [("&Save", ID_OK), ("Cancel", ID_CANCEL)] {
            let button = Button::builder(&self.form.panel)
                .with_label(label)
                .with_id(id)
                .build();
            if id == ID_OK {
                button.set_default();
            }
            row.add(&button, 0, SizerFlag::All, 6);
        }
        self.form.sizer.add_sizer(&row, 0, SizerFlag::AlignRight, 0);
        let outer = BoxSizer::builder(Orientation::Vertical).build();
        outer.add(&self.form.panel, 1, SizerFlag::Expand, 0);
        self.dialog.set_sizer_and_fit(outer, true);
        focus.set_focus();
        self.dialog.show_modal() == ID_OK
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        self.dialog.destroy();
    }
}

/// Saves what was done with a secret's field. Returns what went wrong.
fn store(secret: Secret, (field, forget): &(TextCtrl, Option<CheckBox>)) -> Result<(), String> {
    let typed = field.get_value();
    if forget.is_some_and(|forget| forget.get_value()) {
        secret.store("")
    } else if typed.trim().is_empty() {
        Ok(())
    } else {
        secret.store(typed.trim())
    }
}

fn saved(app: &App, result: Result<(), String>, what: &str) {
    match result {
        Ok(()) => app.notify(&format!("{what} saved")),
        Err(error) => app.problem(&error),
    }
}

pub fn provider(app: &App) {
    let settings = app.settings.borrow().clone();
    let asking = Asking::new(app, "AI provider");
    let form = &asking.form;
    form.label(
        "Used for summaries and answers. Any OpenAI compatible service works, including \
         one on this PC. If yours needs no key, type anything as the key.",
    );
    let base_url = form.text("Address", &settings.base_url, TextCtrlStyle::Default);
    let model = form.text("Model", &settings.model, TextCtrlStyle::Default);
    let key = asking.secret("API key", app.has_key.get());
    let minutes = form.spin(
        "Minutes between summaries, or 0 to turn off",
        (0, 120),
        (settings.summary_interval_secs / 60) as i32,
    );
    let count = form.spin(
        "Missed messages that bring on a summary, or 0 to turn off",
        (0, 500),
        settings.summary_count as i32,
    );
    if !asking.run(&base_url) {
        return;
    }
    let result = store(Secret::ProviderKey, &key);
    app.has_key.set(Secret::ProviderKey.read().is_some());
    app.change(|settings| {
        settings.base_url = base_url.get_value().trim().to_string();
        settings.model = model.get_value().trim().to_string();
        settings.summary_interval_secs = minutes.value().max(0) as u64 * 60;
        settings.summary_count = count.value().max(0) as usize;
    });
    saved(app, result, "AI provider");
}

pub fn voice(app: &App) {
    let settings = app.settings.borrow().clone();
    let asking = Asking::new(app, "Voice");
    let form = &asking.form;
    let engine = form.choice(
        "Speak with",
        &["A Windows voice", "The AI provider"],
        (settings.voice_engine == VoiceEngine::Provider) as usize,
    );
    // A list rather than a combo box, which takes far too long to fill for
    // someone with over a thousand voices.
    let windows_voice = form.list::<String>("Windows voice", 1);
    windows_voice.set_min_size(Size::new(-1, 160));
    let mut rows = vec![(String::new(), "Windows default".to_string())];
    rows.extend(crate::voice::windows_voices().into_iter().map(|name| (name.clone(), name)));
    windows_voice.update_labelled(rows, Select::Key(settings.windows_voice.clone()));
    let rate = form.spin(
        "Windows voice speed, from -10 to 10",
        (-10, 10),
        settings.windows_voice_rate,
    );
    let speech_model = form.text(
        "AI provider's speech model",
        &settings.speech_model,
        TextCtrlStyle::Default,
    );
    let speech_voice = form.text(
        "AI provider's voice",
        &settings.speech_voice,
        TextCtrlStyle::Default,
    );
    let queue_length = form.spin(
        "Most messages waiting to be read",
        (1, 200),
        settings.queue_length as i32,
    );
    let catch_up = form.spin(
        "Skip chat older than this many seconds, or 0 to read it all",
        (0, 3600),
        settings.catch_up_secs as i32,
    );
    if !asking.run(&engine) {
        return;
    }
    let provider = engine.get_selection() == Some(1);
    app.change(|settings| {
        settings.voice_engine =
            if provider { VoiceEngine::Provider } else { VoiceEngine::Windows };
        settings.windows_voice = windows_voice.selected().unwrap_or_default();
        settings.windows_voice_rate = rate.value();
        settings.speech_model = speech_model.get_value().trim().to_string();
        settings.speech_voice = speech_voice.get_value().trim().to_string();
        settings.queue_length = queue_length.value().max(1) as usize;
        settings.catch_up_secs = catch_up.value().max(0) as u64;
    });
    if provider && !app.has_key.get() {
        app.problem("Voice saved, but it needs an API key. Add one with File, AI provider.");
    } else {
        saved(app, Ok(()), "Voice");
    }
}

/// How what the streamer says is turned into words.
pub fn speech_to_text(app: &App) {
    let settings = app.settings.borrow().clone();
    let asking = Asking::new(app, "Speech to text");
    let form = &asking.form;
    let transcriber = form.choice(
        "Turn what you say into words with",
        &["This PC, free and private", "The AI provider, for a small charge"],
        (settings.transcriber == Transcriber::Provider) as usize,
    );
    let labels = MODELS.each_ref().map(|model| {
        let state = if model.is_downloaded() { ", downloaded" } else { "" };
        format!("{}{state}", model.label)
    });
    let labels = labels.each_ref().map(String::as_str);
    let model = form.choice("Model on this PC, for English", &labels, settings.whisper_model);
    let online = form.text(
        "AI provider's model",
        &settings.transcription_model,
        TextCtrlStyle::Default,
    );
    if !asking.run(&transcriber) {
        return;
    }
    let provider = transcriber.get_selection() == Some(1);
    app.change(|settings| {
        settings.transcriber =
            if provider { Transcriber::Provider } else { Transcriber::ThisPc };
        settings.whisper_model = model.get_selection().unwrap_or(0) as usize;
        settings.transcription_model = online.get_value().trim().to_string();
    });
    saved(app, Ok(()), "Speech to text");
    if !provider && !app.whisper_model().is_downloaded() {
        offer_download(app);
    }
}

/// Asks before downloading the model that's chosen.
pub fn offer_download(app: &App) {
    if app.downloading.get() {
        return app.notify("The speech model is still downloading");
    }
    let question = format!(
        "Turning what you say into words on this PC needs a speech model, which is a {} \
         megabyte download from Hugging Face. Download it now?",
        app.whisper_model().megabytes
    );
    let dialog = MessageDialog::builder(&app.w.frame, &question, "Speech model")
        .with_style(MessageDialogStyle::YesNo | MessageDialogStyle::IconQuestion)
        .build();
    if dialog.show_modal() == ID_YES {
        app.download_model();
    }
}

pub fn mastodon(app: &App) {
    let server = app.settings.borrow().mastodon_server.clone();
    let asking = Asking::new(app, "Mastodon account");
    let form = &asking.form;
    form.label(
        "Deckhand reads your mentions and replies. Make an access token on your server, \
         under Preferences, Development, with the read:notifications permission.",
    );
    let address = form.text(
        "Server, such as mastodon.social, or blank for no Mastodon",
        &server,
        TextCtrlStyle::Default,
    );
    let token = asking.secret("Access token", Secret::MastodonToken.read().is_some());
    if !asking.run(&address) {
        return;
    }
    let result = store(Secret::MastodonToken, &token);
    let typed = address.get_value().trim().to_string();
    if !typed.is_empty()
        && let Err(error) = deckhand_mastodon::instance_base_url(&typed)
    {
        app.problem(&error.to_string());
        return;
    }
    app.change(|settings| settings.mastodon_server = typed);
    let what = if app.stream.borrow().is_some() {
        "Mastodon account, for the next stream,"
    } else {
        "Mastodon account"
    };
    saved(app, result, what);
}
