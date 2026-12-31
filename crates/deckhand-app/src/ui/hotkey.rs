//! The global hotkey for talking to Deckhand, which works while a game or
//! OBS is in front.

use super::*;
use wx_utils::global_hotkeys::GlobalHotkeys;
use wx_utils::shortcuts::{KeyChord, ShortcutModel, TabScope, prompt_for_shortcuts};

/// The key as it's saved; "none" turns it off.
#[derive(Clone)]
struct Key(String);

impl Key {
    fn chord(&self) -> Option<KeyChord> {
        KeyChord::parse(&self.0)
    }
}

impl ShortcutModel for Key {
    type Action = ();

    fn tabs(&self) -> Vec<String> {
        vec!["Global hotkeys".to_string()]
    }

    fn tab_scope(&self, _tab: usize) -> TabScope {
        TabScope::Global
    }

    fn actions(&self, _tab: usize) -> Vec<()> {
        vec![()]
    }

    fn action_name(&self, (): ()) -> String {
        "Start or finish talking".to_string()
    }

    fn chord(&self, _tab: usize, (): ()) -> Option<KeyChord> {
        Key::chord(self)
    }

    fn set_chord(&mut self, _tab: usize, (): (), chord: Option<KeyChord>) {
        self.0 = chord.map_or_else(|| "none".to_string(), |chord| chord.to_shortcut_string());
    }

    fn reset_action(&mut self, _tab: usize, (): ()) {
        self.0 = Settings::default().talk_hotkey;
    }

    fn reset_all(&mut self, tab: usize) {
        self.reset_action(tab, ());
    }
}

thread_local! {
    static REGISTERED: RefCell<Option<GlobalHotkeys>> = const { RefCell::new(None) };
}

/// Gives the key back. It has to be done before Deckhand ends: left until
/// then, it waits on a thread Windows has already stopped, and crashes.
pub fn unregister() {
    REGISTERED.with(|slot| slot.borrow_mut().take());
}

pub fn register(app: &App) {
    // The old key has to be given back before it can be taken again.
    unregister();
    let Some(chord) = Key(app.settings.borrow().talk_hotkey.clone()).chord() else {
        return;
    };
    // The callback is on the hotkey's own thread.
    let send = app.send.clone();
    let (handle, taken) = GlobalHotkeys::register(vec![(chord, ())], move |()| {
        let _ = send.send(Event::TalkKey);
    });
    REGISTERED.with(|slot| *slot.borrow_mut() = handle);
    if let Some(chord) = taken.first() {
        app.problem(&format!(
            "Another program already uses {}, the global hotkey for talking to {}. \
             Choose another with File, Global hotkey.",
            chord.to_shortcut_string(),
            app.name()
        ));
    }
}

pub fn edit(app: &App) {
    let current = Key(app.settings.borrow().talk_hotkey.clone());
    if let Some(Key(key)) = prompt_for_shortcuts(&app.w.frame, &current) {
        app.change(|settings| settings.talk_hotkey = key);
        register(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_it_starts_with_is_a_real_key_and_none_is_off() {
        assert!(Key(Settings::default().talk_hotkey).chord().is_some());
        assert!(Key("none".into()).chord().is_none());
    }
}
