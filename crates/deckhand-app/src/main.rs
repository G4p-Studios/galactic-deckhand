//! Galactic Deckhand: a command ship for live broadcasting.

// No console window behind the app in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod acc;
mod audio;
mod clock;
mod microphone;
mod session;
mod settings;
mod sources;
mod speech;
mod ui;
mod voice;
mod whisper;

fn main() {
    let _ = wxdragon::main(|_| {
        // Follow Windows' light or dark mode. Chosen before any window exists.
        wxdragon::app::set_appearance(wxdragon::appearance::Appearance::System);
        ui::build();
    });
}
