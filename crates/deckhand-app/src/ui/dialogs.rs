//! The dialogs for accounts and providers, off the File menu. A saved secret
//! is never shown again, only whether there is one.

use super::form::Form;
use super::*;
use crate::settings::{Snark, Transcriber};
use deckhand_providers::services::ModelUse;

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
        self.run_with(&[("&Save", ID_OK), ("Cancel", ID_CANCEL)], focus) == ID_OK
    }

    /// Adds buttons, shows the dialog, and returns the one that was pressed.
    /// `ID_OK` is the default.
    fn run_with(&self, buttons: &[(&str, Id)], focus: &impl WxWidget) -> Id {
        let row = BoxSizer::builder(Orientation::Horizontal).build();
        for &(label, id) in buttons {
            let button = Button::builder(&self.form.panel)
                .with_label(label)
                .with_id(id)
                .build();
            if id == ID_OK {
                button.set_default();
            }
            // Windows only closes a dialog by itself for the usual two.
            let dialog = self.dialog;
            button.on_click(move |_| dialog.end_modal(id));
            row.add(&button, 0, SizerFlag::All, 6);
        }
        self.form.sizer.add_sizer(&row, 0, SizerFlag::AlignRight, 0);
        let outer = BoxSizer::builder(Orientation::Vertical).build();
        outer.add(&self.form.panel, 1, SizerFlag::Expand, 0);
        self.dialog.set_sizer_and_fit(outer, true);
        focus.set_focus();
        self.dialog.show_modal()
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

pub fn about(app: &App) {
    let text = concat!(
        "Galactic Deckhand ",
        env!("CARGO_PKG_VERSION"),
        "\nA free and open source command ship for live broadcasting, by Alex Chapman. \
         The successor to LiveChatter."
    );
    MessageDialog::builder(&app.w.frame, text, "About Galactic Deckhand")
        .with_style(MessageDialogStyle::OK | MessageDialogStyle::IconInformation)
        .build()
        .show_modal();
}

/// Who the bot is.
pub fn personality(app: &App) {
    let settings = app.settings.borrow().clone();
    let asking = Asking::new(app, "Personality");
    let form = &asking.form;
    let name = form.text("Name", &settings.name, TextCtrlStyle::Default);
    name.set_max_length(LONGEST_NAME);
    let snark = form.choice("Snark level", &["Off", "Mild", "Full"], settings.snark as usize);
    if !asking.run(&name) {
        return;
    }
    let typed = name.get_value().split_whitespace().collect::<Vec<_>>().join(" ");
    app.change(|settings| {
        // Clearing it is the way back to the name it came with.
        settings.name =
            if typed.is_empty() { Persona::DEFAULT_NAME.to_string() } else { typed };
        settings.snark = match snark.get_selection() {
            Some(0) => Snark::Off,
            Some(1) => Snark::Mild,
            _ => Snark::Full,
        };
    });
    app.use_name();
    app.notify(&format!("{} reporting for duty", app.name()));
}

/// Every service's key, in one place.
pub fn accounts(app: &App) {
    let settings = app.settings.borrow().clone();
    let asking = Asking::new(app, "Accounts and keys");
    let form = &asking.form;
    form.label(
        "Fill in only the services you use. Keys are kept in Windows Credential Manager.",
    );
    let secret = |name, secret: Secret| (secret, asking.secret(name, secret.read().is_some()));
    let openai = secret("OpenAI API key", Secret::OpenAiKey);
    let account = form.text(
        "Cloudflare account ID",
        &settings.cloudflare_account,
        TextCtrlStyle::Default,
    );
    let cloudflare = secret("Cloudflare API token", Secret::CloudflareToken);
    let google = secret("Google Cloud API key", Secret::GoogleKey);
    let aws_id = secret("Amazon Polly access key ID", Secret::AwsKeyId);
    let aws_secret = secret("Amazon Polly secret access key", Secret::AwsSecret);
    let region = form.text("Amazon Polly region", &settings.aws_region, TextCtrlStyle::Default);
    let elevenlabs = secret("ElevenLabs API key", Secret::ElevenLabsKey);
    let address = form.text(
        "Address of another OpenAI compatible service, such as Ollama",
        &settings.other_url,
        TextCtrlStyle::Default,
    );
    let other = secret("Other service API key, if it needs one", Secret::OtherKey);
    if !asking.run(&openai.1.0) {
        return;
    }
    let mut result = Ok(());
    for (secret, field) in [openai, cloudflare, google, aws_id, aws_secret, elevenlabs, other] {
        result = result.and(store(secret, &field));
    }
    app.change(|settings| {
        settings.cloudflare_account = account.get_value().trim().to_string();
        settings.aws_region = region.get_value().trim().to_string();
        settings.other_url = address.get_value().trim().to_string();
    });
    app.check_brain();
    saved(app, result, "Accounts and keys");
}

/// Fills a combo box with a service's models, keeping what's typed in it.
/// `turn` is the control's count of fills, so that a slow answer about the
/// last service doesn't replace this one's.
fn fill_models(
    app: &App,
    combo: ComboBox,
    turn: &Rc<Cell<u64>>,
    ask: impl FnOnce() -> Offers + Send + 'static,
) {
    turn.set(turn.get() + 1);
    let (turn, mine) = (turn.clone(), turn.get());
    empty(&combo);
    app.ask_for(ask, move |app, offers| {
        if turn.get() != mine {
            return;
        }
        match offers {
            Ok(offers) => {
                let ids: Vec<&str> = offers.iter().map(|offer| offer.id.as_str()).collect();
                let typed = combo.get_value();
                combo.set_items(&ids);
                combo.set_value(if typed.is_empty() { ids.first().unwrap_or(&"") } else { &typed });
            }
            Err(error) => app.notify(&format!("Couldn't list the models: {error}")),
        }
    });
}

/// Takes the choices out of a combo box, but not what's typed in it.
fn empty(combo: &ComboBox) {
    let typed = combo.get_value();
    combo.clear();
    combo.set_value(&typed);
}

const BRAINS: [(Brain, &str); 3] = [
    (Brain::OpenAi, "OpenAI"),
    (Brain::Cloudflare, "Cloudflare Workers AI"),
    (Brain::Other, "Another service, or this PC, such as Ollama"),
];

pub fn provider(app: &App) {
    // Changes are made here, and only kept if the dialog is saved.
    let draft = Rc::new(RefCell::new(app.settings.borrow().clone()));
    let asking = Asking::new(app, "Summaries and answers");
    let form = &asking.form;
    let brain = draft.borrow().brain;
    let selected = BRAINS.iter().position(|(each, _)| *each == brain).unwrap_or(0);
    let provider = form.choice("Provider", &BRAINS.map(|(_, name)| name), selected);
    let model = form.combo("Model", draft.borrow_mut().brain_model());
    let (secs, count) = {
        let draft = draft.borrow();
        (draft.summary_interval_secs, draft.summary_count)
    };
    let minutes = form.spin(
        "Minutes between summaries, or 0 to turn off",
        (0, 120),
        (secs / 60) as i32,
    );
    let count = form.spin(
        "Missed messages that bring on a summary, or 0 to turn off",
        (0, 500),
        count as i32,
    );
    let turn = Rc::new(Cell::new(0));
    let fill = {
        let draft = draft.clone();
        move |app: &App| {
            let settings = draft.borrow().clone();
            fill_models(app, model, &turn, move || brain_models(&settings));
        }
    };
    fill(app);
    provider.on_selection_changed({
        let draft = draft.clone();
        move |_| {
            *draft.borrow_mut().brain_model() = model.get_value().trim().to_string();
            let chosen = provider.get_selection().unwrap_or(0) as usize;
            draft.borrow_mut().brain = BRAINS[chosen].0;
            model.set_value(draft.borrow_mut().brain_model());
            with_app(&fill);
        }
    });
    let save = asking.run(&provider);
    app.stop_asking();
    if !save {
        return;
    }
    *draft.borrow_mut().brain_model() = model.get_value().trim().to_string();
    let draft = draft.borrow();
    app.change(|settings| {
        settings.brain = draft.brain;
        settings.openai_model = draft.openai_model.clone();
        settings.cloudflare_model = draft.cloudflare_model.clone();
        settings.other_model = draft.other_model.clone();
        settings.summary_interval_secs = minutes.value().max(0) as u64 * 60;
        settings.summary_count = count.value().max(0) as usize;
    });
    app.check_brain();
    if app.can_think.get() {
        saved(app, Ok(()), "Summaries and answers");
    } else {
        app.problem(&format!("Saved, but it won't work yet. {}", app.brain_needs()));
    }
}

fn brain_models(settings: &Settings) -> Offers {
    let models = match settings.brain {
        Brain::OpenAi => return openai_models(ModelUse::Chat),
        Brain::Cloudflare if settings.cloudflare_account.is_empty() => {
            return Err(format!("your Cloudflare account ID isn't saved. {ADD_KEY}"));
        }
        Brain::Cloudflare => services::cloudflare_models(
            &settings.cloudflare_account,
            &need(Secret::CloudflareToken, "Cloudflare API token")?,
        ),
        Brain::Other => services::compatible_models(
            &settings.other_url,
            &ApiKey::new(Secret::OtherKey.read().unwrap_or_default()),
            ModelUse::Chat,
        ),
    };
    models.map_err(|e| e.to_string())
}

fn openai_models(purpose: ModelUse) -> Offers {
    services::compatible_models(OPENAI, &need(Secret::OpenAiKey, "OpenAI key")?, purpose)
        .map_err(|e| e.to_string())
}

/// A key that has to be there.
fn need(secret: Secret, name: &str) -> Result<ApiKey, String> {
    secret
        .read()
        .map(ApiKey::new)
        .ok_or_else(|| format!("your {name} isn't saved. {ADD_KEY}"))
}

const ENGINES: [(VoiceEngine, &str); 7] = [
    (VoiceEngine::Windows, "A Windows voice"),
    (VoiceEngine::ScreenReader, "My screen reader"),
    (VoiceEngine::OpenAi, "OpenAI"),
    (VoiceEngine::Google, "Google Cloud"),
    (VoiceEngine::Polly, "Amazon Polly"),
    (VoiceEngine::ElevenLabs, "ElevenLabs"),
    (VoiceEngine::Other, "Another OpenAI compatible service"),
];

/// The voices an engine has. An empty id is the engine's own choice.
fn engine_voices(settings: &Settings) -> Offers {
    let own = |label: &str| Offer { id: String::new(), label: label.to_string() };
    let named = |name: &str| Offer { id: name.to_string(), label: name.to_string() };
    let offers = match settings.voice_engine {
        VoiceEngine::ScreenReader => return Ok(vec![own("Your screen reader's own voice")]),
        VoiceEngine::Other => return Ok(vec![own("Type the voice's name below")]),
        VoiceEngine::Windows => {
            let mut voices = vec![own("Windows default")];
            voices.extend(crate::voice::windows_voices().iter().map(|name| named(name)));
            return Ok(voices);
        }
        VoiceEngine::OpenAi => return Ok(services::OPENAI_VOICES.map(named).to_vec()),
        VoiceEngine::Google => GoogleVoice::new(need(Secret::GoogleKey, "Google Cloud key")?, "")
            .voices()
            .map(|voices| std::iter::once(own("Google's choice")).chain(voices).collect()),
        VoiceEngine::Polly => {
            let id = need(Secret::AwsKeyId, "Amazon Polly access key ID")?;
            let secret = need(Secret::AwsSecret, "Amazon Polly secret access key")?;
            Polly::new(id, secret, &settings.aws_region, "").voices()
        }
        VoiceEngine::ElevenLabs => {
            ElevenLabs::new(need(Secret::ElevenLabsKey, "ElevenLabs key")?, "", "").voices()
        }
    };
    offers.map_err(|e| e.to_string())
}

fn speech_models(settings: &Settings) -> Offers {
    match settings.voice_engine {
        VoiceEngine::OpenAi => openai_models(ModelUse::Speech),
        VoiceEngine::ElevenLabs => ElevenLabs::new(need(Secret::ElevenLabsKey, "ElevenLabs key")?, "", "")
            .models()
            .map_err(|e| e.to_string()),
        VoiceEngine::Other => services::compatible_models(
            &settings.other_url,
            &ApiKey::new(Secret::OtherKey.read().unwrap_or_default()),
            ModelUse::Speech,
        )
        .map_err(|e| e.to_string()),
        _ => Ok(Vec::new()),
    }
}

/// The Voice dialog's controls that depend on the engine.
struct VoiceControls {
    draft: RefCell<Settings>,
    /// The voices by id. `None` is a row that isn't one, such as "Loading".
    list: QuietList<Option<String>>,
    typed: TextCtrl,
    model: ComboBox,
    rate: SpinCtrl,
    voices_turn: Cell<u64>,
    models_turn: Rc<Cell<u64>>,
}

impl VoiceControls {
    /// Puts what's chosen into the draft.
    fn keep(&self) {
        let mut draft = self.draft.borrow_mut();
        draft.windows_voice_rate = self.rate.value();
        let voice = if draft.voice_engine == VoiceEngine::Other {
            Some(self.typed.get_value().trim().to_string())
        } else {
            self.list.selected().flatten()
        };
        if let (Some(voice), Some(slot)) = (voice, draft.voice()) {
            *slot = voice;
        }
        if let Some(model) = draft.speech_model() {
            *model = self.model.get_value().trim().to_string();
        }
    }

    /// Shows the draft's engine, and asks it for its voices and models.
    fn show(self: &Rc<Self>, app: &App) {
        let settings = {
            let mut draft = self.draft.borrow_mut();
            let engine = draft.voice_engine;
            self.rate.enable(engine == VoiceEngine::Windows);
            self.typed.enable(engine == VoiceEngine::Other);
            self.typed.set_value(&draft.other_voice.clone());
            let model = draft.speech_model().cloned();
            self.model.enable(model.is_some());
            self.model.set_value(model.as_deref().unwrap_or(""));
            draft.clone()
        };
        let row = |text: &str| vec![(None, text.to_string())];
        self.list.update_labelled(row("Loading voices"), Select::Start);
        let mine = self.voices_turn.get() + 1;
        self.voices_turn.set(mine);
        let controls = self.clone();
        let asked = settings.clone();
        app.ask_for(
            move || engine_voices(&asked),
            move |app, offers| {
                if controls.voices_turn.get() != mine {
                    return;
                }
                match offers {
                    Ok(offers) => {
                        let rows = offers.into_iter().map(|o| (Some(o.id), o.label)).collect();
                        let chosen = controls.draft.borrow_mut().voice().cloned();
                        let chosen = Select::Key(Some(chosen.unwrap_or_default()));
                        controls.list.update_labelled(rows, chosen);
                    }
                    Err(error) => {
                        let text = format!("No voices: {error}");
                        controls.list.update_labelled(row(&text), Select::Start);
                        app.notify(&text);
                    }
                }
            },
        );
        if self.model.is_enabled() {
            fill_models(app, self.model, &self.models_turn, move || speech_models(&settings));
        } else {
            empty(&self.model);
        }
    }
}

pub fn voice(app: &App) {
    let settings = app.settings.borrow().clone();
    let asking = Asking::new(app, "Voice");
    let form = &asking.form;
    let selected = ENGINES
        .iter()
        .position(|(engine, _)| *engine == settings.voice_engine)
        .unwrap_or(0);
    let engine = form.choice("Speak with", &ENGINES.map(|(_, name)| name), selected);
    // A list rather than a combo box, which takes far too long to fill for
    // someone with over a thousand voices.
    let list = form.list("Voice", 1);
    list.set_min_size(Size::new(-1, 160));
    let typed = form.text("Voice name, for another service", "", TextCtrlStyle::Default);
    let model = form.combo("Speech model", "");
    let rate = form.spin(
        "Windows voice speed, from -10 to 10",
        (-10, 10),
        settings.windows_voice_rate,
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
    let controls = Rc::new(VoiceControls {
        draft: RefCell::new(settings),
        list,
        typed,
        model,
        rate,
        voices_turn: Cell::new(0),
        models_turn: Rc::new(Cell::new(0)),
    });
    controls.show(app);
    engine.on_selection_changed({
        let controls = controls.clone();
        move |_| {
            controls.keep();
            let chosen = engine.get_selection().unwrap_or(0) as usize;
            controls.draft.borrow_mut().voice_engine = ENGINES[chosen].0;
            with_app(|app| controls.show(app));
        }
    });
    let save = asking.run(&engine);
    app.stop_asking();
    if !save {
        return;
    }
    controls.keep();
    let mut settings = controls.draft.borrow().clone();
    settings.queue_length = queue_length.value().max(1) as usize;
    settings.catch_up_secs = catch_up.value().max(0) as u64;
    app.change(|current| *current = settings);
    match app.make_voice() {
        Ok(_) => saved(app, Ok(()), "Voice"),
        Err(why) => app.problem(&format!("Saved, but it won't speak yet. {why}")),
    }
}

/// How what the streamer says is turned into words.
pub fn speech_to_text(app: &App) {
    let settings = app.settings.borrow().clone();
    let asking = Asking::new(app, "Speech to text");
    let form = &asking.form;
    let transcriber = form.choice(
        "Turn what you say into words with",
        &["This PC, free and private", "OpenAI, for a small charge"],
        (settings.transcriber == Transcriber::OpenAi) as usize,
    );
    let labels = MODELS.each_ref().map(|model| {
        let state = if model.is_downloaded() { ", downloaded" } else { "" };
        format!("{}{state}", model.label)
    });
    let labels = labels.each_ref().map(String::as_str);
    let model = form.choice("Model on this PC, for English", &labels, settings.whisper_model);
    let online = form.combo("OpenAI's model", &settings.openai_transcription_model);
    // Without a key there's nothing to list, and no need to say so to someone
    // who uses this PC.
    if Secret::OpenAiKey.read().is_some() {
        let turn = Rc::new(Cell::new(0));
        fill_models(app, online, &turn, || openai_models(ModelUse::Transcription));
    }
    let save = asking.run(&transcriber);
    app.stop_asking();
    if !save {
        return;
    }
    let provider = transcriber.get_selection() == Some(1);
    app.change(|settings| {
        settings.transcriber =
            if provider { Transcriber::OpenAi } else { Transcriber::ThisPc };
        settings.whisper_model = model.get_selection().unwrap_or(0) as usize;
        settings.openai_transcription_model = online.get_value().trim().to_string();
    });
    if provider && Secret::OpenAiKey.read().is_none() {
        app.problem(&format!("Saved, but it needs your OpenAI key. {ADD_KEY}"));
    } else {
        saved(app, Ok(()), "Speech to text");
    }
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
    match app.mastodon_account() {
        Some(account) => mastodon_signed_in(app, &account),
        None => mastodon_signed_out(app),
    }
}

fn mastodon_signed_out(app: &App) {
    let asking = Asking::new(app, "Sign in to Mastodon");
    let form = &asking.form;
    form.label(
        "Deckhand reads your mentions and replies, and can't post or change anything. \
         You sign in on your server's own page, in your browser.",
    );
    let server = form.text("Server, such as mastodon.social", "", TextCtrlStyle::Default);
    if asking.run_with(&[("&Sign in", ID_OK), ("Cancel", ID_CANCEL)], &server) != ID_OK {
        return;
    }
    let typed = server.get_value().trim().to_string();
    match deckhand_mastodon::instance_base_url(&typed) {
        Ok(_) => app.sign_in_to_mastodon(typed),
        Err(error) => app.problem(&error.to_string()),
    }
}

fn mastodon_signed_in(app: &App, account: &Account) {
    let asking = Asking::new(app, "Mastodon account");
    let form = &asking.form;
    let name = form.text("Signed in as", &account.name, TextCtrlStyle::ReadOnly);
    let read = form.check(
        "&Read my mentions and replies along with chat",
        app.settings.borrow().read_mastodon,
    );
    let buttons = [("&Save", ID_OK), ("Sign &out", ID_NO), ("Cancel", ID_CANCEL)];
    match asking.run_with(&buttons, &name) {
        ID_OK => {
            app.change(|settings| settings.read_mastodon = read.get_value());
            let what = if app.stream.borrow().is_some() {
                "Mastodon account, for the next time you start reading chat,"
            } else {
                "Mastodon account"
            };
            saved(app, Ok(()), what);
        }
        ID_NO => app.sign_out_of_mastodon(account.clone()),
        _ => {}
    }
}
