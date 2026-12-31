//! Updates, from this project's releases on GitHub. ship-shape shows the
//! dialogs, checks the signature, installs the new version and starts it.

use super::*;
use ship_shape::{UpdateChannel, UpdaterConfig};

/// The key that signs releases, from `installer/minisign.pub`. An update it
/// didn't sign is never installed. Empty in a build made without one.
const KEY: &str = env!("DECKHAND_UPDATE_KEY");

pub fn check(app: &App, trigger: CheckTrigger) {
    if KEY.is_empty() {
        if trigger == CheckTrigger::Manual {
            app.problem("This copy of Deckhand was built without update checking.");
        }
        return;
    }
    let config = UpdaterConfig::new(
        "G4p-Studios/galactic-deckhand",
        "deckhand",
        "Galactic Deckhand",
        KEY,
        env!("CARGO_PKG_VERSION"),
    )
    // Out of sight, with no wizard. Windows still asks for permission when
    // Deckhand is installed for everyone.
    .with_installer_args(["/verysilent", "/suppressmsgboxes", "/norestart"]);
    ship_shape::ui::run_update_check_with_exit_handler(
        Arc::new(config),
        &app.w.frame,
        UpdateChannel::Stable,
        trigger,
        // Closing the usual way saves the log and the settings.
        || {
            with_app(|app| {
                app.w.frame.close(true);
            });
        },
    );
}
