//! Screen reader plumbing for wxWidgets controls on Windows. The techniques
//! here follow Pubsplash (MIT, Brandon Cross), which documents why each is
//! needed.

use wxdragon::accessible::{AccStatus, Accessible, AccessibleImpl};
use wxdragon::prelude::*;

struct NameOnly(String);

impl AccessibleImpl for NameOnly {
    // The trait's default answers "zero children" instead of deferring.
    fn get_child_count(&self) -> (AccStatus, i32) {
        (AccStatus::NotImplemented, 0)
    }

    fn get_name(&self, child_id: i32) -> (AccStatus, Option<String>) {
        if child_id == 0 {
            (AccStatus::Ok, Some(self.0.clone()))
        } else {
            (AccStatus::NotImplemented, None)
        }
    }
}

/// Gives a control the name a screen reader announces. wx does not pass on
/// the `StaticText` label beside a text field, slider or choice. Not for
/// lists, which name themselves.
pub fn name(widget: &dyn WxWidget, name: &str) {
    widget.set_accessible(Accessible::new(widget, NameOnly(name.to_string())));
}
